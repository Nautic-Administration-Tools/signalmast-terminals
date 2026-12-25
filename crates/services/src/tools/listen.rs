//! Local TCP listeners and the processes that own them.
use super::job::{self, Job};
use eframe::egui;
use std::net::IpAddr;

#[derive(Clone, Debug, PartialEq)]
pub struct Listener {
    pub address: IpAddr,
    pub port: u16,
    pub pid: u32,
    pub process: String,
}

#[cfg(windows)]
mod system {
    use super::Listener;
    use anyhow::{ensure, Result};
    use std::{
        collections::HashMap,
        net::{IpAddr, Ipv4Addr, Ipv6Addr},
    };
    use windows::Win32::{
        Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER},
        NetworkManagement::IpHelper::*,
        Networking::WinSock::{AF_INET, AF_INET6},
        System::Diagnostics::ToolHelp::*,
    };

    fn table(family: u32) -> Result<Vec<u32>> {
        let mut size = 0u32;
        // u32 storage keeps the rows aligned. The table can grow between calls.
        let mut buffer: Vec<u32> = Vec::new();
        for _ in 0..8 {
            let pointer = (!buffer.is_empty()).then(|| buffer.as_mut_ptr().cast());
            let status = unsafe {
                GetExtendedTcpTable(
                    pointer,
                    &mut size,
                    false,
                    family,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            if status == 0 && !buffer.is_empty() {
                return Ok(buffer);
            }
            ensure!(
                status == 0 || status == ERROR_INSUFFICIENT_BUFFER.0,
                "Windows could not list listening ports (error {status})"
            );
            size += 4096;
            buffer = vec![0; size.div_ceil(4) as usize];
            size = (buffer.len() * 4) as u32;
        }
        anyhow::bail!("The list of ports keeps changing. Try Refresh")
    }

    /// The table is a row count followed by the rows.
    fn rows<T: Copy>(buffer: &[u32]) -> impl Iterator<Item = T> + '_ {
        let fits = (buffer.len() * 4).saturating_sub(4) / std::mem::size_of::<T>();
        let count = buffer.first().map_or(0, |&n| n as usize).min(fits);
        (0..count)
            .map(move |i| unsafe { buffer.as_ptr().add(1).cast::<T>().add(i).read_unaligned() })
    }

    fn port(raw: u32) -> u16 {
        u16::from_be(raw as u16)
    }

    fn names() -> HashMap<u32, String> {
        let mut names = HashMap::new();
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return names;
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
            while more {
                let name = &entry.szExeFile;
                let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                names.insert(entry.th32ProcessID, String::from_utf16_lossy(&name[..end]));
                more = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
        names
    }

    pub fn listeners() -> Result<Vec<Listener>> {
        let names = names();
        let entry = |address: IpAddr, raw: u32, pid: u32| Listener {
            address,
            port: port(raw),
            pid,
            process: names.get(&pid).cloned().unwrap_or_default(),
        };
        let mut all: Vec<_> = rows::<MIB_TCPROW_OWNER_PID>(&table(AF_INET.0.into())?)
            .map(|r| {
                let address = Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes());
                entry(address.into(), r.dwLocalPort, r.dwOwningPid)
            })
            .collect();
        all.extend(
            rows::<MIB_TCP6ROW_OWNER_PID>(&table(AF_INET6.0.into())?).map(|r| {
                let address = Ipv6Addr::from(r.ucLocalAddr);
                entry(address.into(), r.dwLocalPort, r.dwOwningPid)
            }),
        );
        Ok(all)
    }
}

/// Listening rows of /proc/net/tcp or tcp6 as (address, port, socket inode).
#[cfg(any(test, target_os = "linux"))]
pub fn parse_proc(text: &str) -> Vec<(IpAddr, u16, u64)> {
    fn address(hex: &str) -> Option<IpAddr> {
        // Each 32-bit group is printed in the machine's byte order.
        let mut bytes = Vec::new();
        for group in hex.as_bytes().chunks(8) {
            let group = std::str::from_utf8(group).ok()?;
            bytes.extend(u32::from_str_radix(group, 16).ok()?.to_le_bytes());
        }
        match bytes.len() {
            4 => Some(<[u8; 4]>::try_from(bytes).ok()?.into()),
            16 => Some(<[u8; 16]>::try_from(bytes).ok()?.into()),
            _ => None,
        }
    }
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            let (ip, port) = fields.get(1)?.split_once(':')?;
            if *fields.get(3)? != "0A" {
                return None;
            }
            Some((
                address(ip)?,
                u16::from_str_radix(port, 16).ok()?,
                fields.get(9)?.parse().ok()?,
            ))
        })
        .collect()
}

#[cfg(target_os = "linux")]
mod system {
    use super::Listener;
    use anyhow::{Context, Result};
    use std::{collections::HashMap, fs};

    /// Socket inode to (pid, name), for the processes this user may inspect.
    fn owners() -> HashMap<u64, (u32, String)> {
        let mut owners = HashMap::new();
        for process in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = process.file_name().to_str().and_then(|s| s.parse().ok()) else {
                continue;
            };
            let name = fs::read_to_string(process.path().join("comm")).unwrap_or_default();
            for fd in fs::read_dir(process.path().join("fd"))
                .into_iter()
                .flatten()
                .flatten()
            {
                let inode = fs::read_link(fd.path()).ok().and_then(|l| {
                    l.to_str()?
                        .strip_prefix("socket:[")?
                        .strip_suffix(']')?
                        .parse()
                        .ok()
                });
                if let Some(inode) = inode {
                    owners.insert(inode, (pid, name.trim().to_owned()));
                }
            }
        }
        owners
    }

    pub fn listeners() -> Result<Vec<Listener>> {
        let owners = owners();
        let mut text =
            super::parse_proc(&fs::read_to_string("/proc/net/tcp").context("Read /proc/net/tcp")?);
        text.extend(super::parse_proc(
            &fs::read_to_string("/proc/net/tcp6").unwrap_or_default(),
        ));
        Ok(text
            .into_iter()
            .map(|(address, port, inode)| {
                let (pid, process) = owners.get(&inode).cloned().unwrap_or_default();
                Listener {
                    address,
                    port,
                    pid,
                    process,
                }
            })
            .collect())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    pub fn listeners() -> anyhow::Result<Vec<super::Listener>> {
        anyhow::bail!("Listing listening ports is not available on this system")
    }
}

pub fn listeners() -> anyhow::Result<Vec<Listener>> {
    let mut all = system::listeners()?;
    all.sort_by_key(|l| (l.port, l.address));
    Ok(all)
}

#[derive(Default)]
pub struct Listening {
    job: Option<Job<Result<Vec<Listener>, String>>>,
    rows: Option<Vec<Listener>>,
    filter: String,
    error: String,
}
impl Listening {
    fn refresh(&mut self, ctx: &egui::Context) {
        self.error.clear();
        self.job = Some(Job::spawn(ctx, |sink| {
            sink.send(listeners().map_err(|e| e.to_string()));
        }));
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if self.rows.is_none() && self.job.is_none() && self.error.is_empty() {
            self.refresh(ui.ctx());
        }
        if let Some(job) = &mut self.job {
            for result in job.poll() {
                match result {
                    Ok(rows) => self.rows = Some(rows),
                    Err(e) => self.error = e,
                }
            }
            if job.done() {
                self.job = None;
            }
        }
        ui.weak("Programs on this computer that accept TCP connections.");
        job::field(ui, "Filter", &mut self.filter, "port or program name");
        if ui.button("Refresh").clicked() {
            self.refresh(ui.ctx());
        }
        job::error(ui, &self.error);
        let Some(rows) = &self.rows else { return };
        let filter = self.filter.trim().to_lowercase();
        let shown: Vec<_> = rows
            .iter()
            .filter(|l| {
                filter.is_empty()
                    || l.port.to_string().contains(&filter)
                    || l.process.to_lowercase().contains(&filter)
            })
            .collect();
        ui.label(format!("{} listeners", shown.len()));
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().max_height(250.).show_rows(
            ui,
            height,
            shown.len(),
            |ui, range| {
                egui::Grid::new("listeners")
                    .striped(true)
                    .min_col_width(60.)
                    .show(ui, |ui| {
                        for l in &shown[range] {
                            ui.monospace(l.port.to_string());
                            ui.label(l.address.to_string());
                            ui.label(if l.process.is_empty() {
                                "unknown"
                            } else {
                                &l.process
                            });
                            ui.label(if l.pid == 0 {
                                String::new()
                            } else {
                                format!("PID {}", l.pid)
                            });
                            ui.end_row();
                        }
                    });
            },
        );
    }
}
