//! File work against servers with links, hidden files, false sizes and lost connections.
use super::{
    browser::Browser,
    tests::{at, client, data, disk, down, file, folder, link, sample, up, Fake, Rig},
    transfer::{Choice, Kind},
    worker::{Job, Target, Update},
};
use crate::{
    protocol::Profile,
    remote::{Ask, Connector, Login, Presence, Progress, Remote},
};
use anyhow::{ensure, Result};
use eframe::egui::{self, accesskit::Role};
use egui_kittest::{kittest::Queryable, Harness};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};
use zeroize::Zeroizing;

struct NoAnswer;
impl Ask for NoAnswer {
    fn ask(&self, question: &str, _: bool) -> Result<Zeroizing<String>> {
        anyhow::bail!("unexpected question {question}")
    }
}
fn login(user: &str, port: u16) -> Profile {
    Profile {
        host: "127.0.0.1".into(),
        port,
        user: user.into(),
        ..Default::default()
    }
}
fn ftp(p: &Profile, password: &str) -> Box<dyn Remote> {
    let login = Login::new(Zeroizing::new(password.into()), false);
    crate::ftp::connector(p, login)(&NoAnswer).unwrap()
}
/// Delete one folder like the browser does. Returns the error, if there was one.
fn delete(rig: &Rig, path: &str) -> Option<String> {
    let target = Target {
        path: path.into(),
        folder: true,
    };
    rig.queue
        .push(Job::Delete(vec![target], Default::default()));
    let mut error = None;
    rig.until(|u| match u {
        Update::Error(e) => {
            error = Some(e);
            None
        }
        Update::Idle => Some(()),
        _ => None,
    });
    error
}
fn stamp(path: &Path, time: u64) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(time))
        .unwrap()
}
fn time(path: &Path) -> u64 {
    let time = fs::metadata(path).unwrap().modified().unwrap();
    time.duration_since(UNIX_EPOCH).unwrap().as_secs()
}

#[derive(Clone)]
enum Thing {
    Folder,
    File(Vec<u8>),
    Link(&'static str),
}
/// How an FTP server treats links and files that it may not show.
#[derive(Clone, Copy)]
struct Ways {
    /// The MLST line of FEAT. Empty without MLSD.
    facts: &'static str,
    /// MLSD names links.
    marks: bool,
    /// LIST: "l" shows links, "d" shows what is behind them, "" refuses.
    list: &'static str,
    /// PWD names the place behind a link.
    physical: bool,
    /// The refusal of RMD for a link and for a folder with content.
    refusals: [&'static str; 2],
    /// DELE deletes a link.
    unlink: bool,
}
const PYFTPDLIB: Ways = Ways {
    facts: " MLST type*;size*;modify*;\r\n",
    marks: false,
    list: "l",
    physical: false,
    refusals: ["550 Not a directory.", "550 Directory not empty."],
    unlink: true,
};
struct Site {
    things: Mutex<BTreeMap<String, Thing>>,
    log: Mutex<Vec<String>>,
    ways: Ways,
    /// A folder that takes uploads and shows nothing.
    blind: &'static str,
    rules: Mutex<Rules>,
}
/// How an FTP server treats a file that gets replaced.
#[derive(Clone, Copy)]
struct Rules {
    /// Permissions in LIST.
    mode: &'static str,
    chmod: bool,
    /// The connection ends after this many bytes of an upload.
    cut: Option<usize>,
    /// Keep only this many bytes and report success.
    lose: Option<usize>,
    /// Refuse uploads to hidden names.
    visible: bool,
    /// RNFR does not work.
    fixed: bool,
    /// RNTO does not replace a file.
    careful: bool,
    /// RNTO never gives this name.
    never: &'static str,
    /// DELE does not work.
    keeps: bool,
}
const RULES: Rules = Rules {
    mode: "-rw-r--r--",
    chmod: false,
    cut: None,
    lose: None,
    visible: false,
    fixed: false,
    careful: false,
    never: "",
    keeps: false,
};
impl Site {
    fn new(ways: Ways) -> Arc<Self> {
        let mut things = BTreeMap::new();
        for path in ["/", "/home", "/home/x", "/home/x/sub", "/keep", "/drop"] {
            things.insert(path.into(), Thing::Folder);
        }
        for path in ["/home/x/a", "/home/x/sub/b", "/keep/safe", "/drop/there"] {
            things.insert(path.into(), Thing::File(b"old".into()));
        }
        things.insert("/home/x/out".into(), Thing::Link("/keep"));
        things.insert("/home/x/sub/up".into(), Thing::Link("/home/x"));
        Arc::new(Self {
            things: Mutex::new(things),
            log: Default::default(),
            ways,
            blind: "/drop",
            rules: Mutex::new(RULES),
        })
    }
    fn get(&self, path: &str) -> Option<Thing> {
        self.things.lock().unwrap().get(path).cloned()
    }
    fn has(&self, path: &str) -> bool {
        self.get(path).is_some()
    }
    fn text(&self, path: &str) -> Vec<u8> {
        match self.get(path) {
            Some(Thing::File(data)) => data,
            _ => panic!("no file {path}"),
        }
    }
    fn logged(&self, start: &str) -> usize {
        let log = self.log.lock().unwrap();
        log.iter().filter(|l| l.starts_with(start)).count()
    }
    /// Follow links, in the last name too when `all`.
    fn real(&self, path: &str, all: bool) -> String {
        let names: Vec<_> = path.split('/').filter(|n| !n.is_empty()).collect();
        let mut at = String::new();
        for (i, name) in names.iter().enumerate() {
            at = format!("{at}/{name}");
            while let Some(Thing::Link(to)) = self.get(&at).filter(|_| all || i + 1 < names.len()) {
                at = to.into()
            }
        }
        if at.is_empty() {
            "/".into()
        } else {
            at
        }
    }
    fn rows(&self, dir: &str, facts: bool) -> Option<String> {
        let real = self.real(dir, true);
        let mut out = String::new();
        if facts {
            out.push_str("type=cdir; .\r\n")
        }
        if real == self.blind {
            return Some(String::new());
        }
        let all = self.things.lock().unwrap().clone();
        for (path, thing) in &all {
            let (parent, name) = path.rsplit_once('/')?;
            if name.is_empty() || parent.trim_end_matches('/') != real.trim_end_matches('/') {
                continue;
            }
            out += &match thing {
                Thing::File(data) if facts => format!(
                    "type=file;size={};modify=20231114221320; {name}\r\n",
                    data.len()
                ),
                Thing::File(data) => {
                    let mode = self.rules.lock().unwrap().mode;
                    format!("{mode} 1 me me {} Nov 14  2023 {name}\r\n", data.len())
                }
                Thing::Link(to) if facts && self.ways.marks => {
                    format!("type=OS.unix=slink:{to}; {name}\r\n")
                }
                Thing::Link(to) if !facts && self.ways.list == "l" => {
                    format!("lrwxrwxrwx 1 me me 5 Nov 14  2023 {name} -> {to}\r\n")
                }
                _ if facts => format!("type=dir; {name}\r\n"),
                _ => format!("drwxr-xr-x 2 me me 4096 Nov 14  2023 {name}\r\n"),
            };
        }
        Some(out)
    }
    fn start(self: &Arc<Self>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let site = self.clone();
        thread::spawn(move || {
            for tcp in listener.incoming().map_while(Result::ok) {
                let site = site.clone();
                thread::spawn(move || site.session(tcp));
            }
        });
        port
    }
    fn session(&self, tcp: TcpStream) -> Option<()> {
        let mut input = BufReader::new(tcp.try_clone().ok()?);
        let mut output = tcp;
        let (mut cwd, mut passive) = ("/home".to_string(), None::<TcpListener>);
        let mut renaming = String::new();
        output.write_all(b"220 ready\r\n").ok()?;
        loop {
            let mut line = String::new();
            if input.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            self.log.lock().unwrap().push(line.into());
            let (verb, arg) = line.split_once(' ').unwrap_or((line, ""));
            let (own, real) = (self.real(arg, false), self.real(arg, true));
            let hidden = own.starts_with(&format!("{}/", self.blind));
            let rules = *self.rules.lock().unwrap();
            let reply = match verb {
                "USER" => "331 password".into(),
                "PASS" if arg == "secret" => "230 in".into(),
                "FEAT" => format!(
                    "211-Features\r\n{} SIZE\r\n MDTM\r\n MFMT\r\n211 end",
                    self.ways.facts
                ),
                "OPTS" | "TYPE" | "NOOP" => "200 ok".into(),
                "PWD" => format!("257 \"{cwd}\""),
                "CWD" => match self.get(&real) {
                    Some(Thing::Folder) => {
                        cwd = if self.ways.physical { real } else { arg.into() };
                        "250 ok".into()
                    }
                    _ => "550 no".into(),
                },
                "EPSV" => {
                    let l = TcpListener::bind("127.0.0.1:0").ok()?;
                    let port = l.local_addr().ok()?.port();
                    passive = Some(l);
                    format!("229 ok (|||{port}|)")
                }
                "SITE" if rules.chmod && arg == "HELP" => "214 CHMOD".into(),
                "SITE" if rules.chmod => "200 ok".into(),
                "STOR" if rules.visible && arg.contains("/.") => {
                    passive = None;
                    "553 no hidden files".into()
                }
                "RNFR" if rules.fixed => "502 no".into(),
                "RNFR" if self.has(&own) => {
                    renaming = own;
                    "350 to?".into()
                }
                "RNFR" => "550 no".into(),
                "RNTO" if own == rules.never || rules.careful && self.has(&own) => "553 no".into(),
                "RNTO" => {
                    let mut things = self.things.lock().unwrap();
                    let thing = things.remove(&renaming)?;
                    things.insert(own, thing);
                    "250 ok".into()
                }
                "DELE" if rules.keeps => "550 no".into(),
                "LIST" if self.ways.list.is_empty() => {
                    passive = None;
                    "502 no".into()
                }
                "RETR" if !matches!(self.get(&real), Some(Thing::File(_))) => {
                    passive = None;
                    "550 not a file".into()
                }
                "LIST" | "MLSD" | "RETR" | "STOR" => {
                    let mut data = passive.take()?.accept().ok()?.0;
                    output.write_all(b"150 go\r\n").ok()?;
                    match verb {
                        "STOR" => {
                            let mut bytes = Vec::new();
                            data.read_to_end(&mut bytes).ok()?;
                            if let Some(n) = rules.cut.or(rules.lose) {
                                bytes.truncate(n)
                            }
                            let mut things = self.things.lock().unwrap();
                            things.insert(real, Thing::File(bytes));
                            if rules.cut.is_some() {
                                return None;
                            }
                        }
                        "RETR" => data.write_all(&self.text(&real)).ok()?,
                        _ => {
                            let rows = self.rows(&cwd, verb == "MLSD")?;
                            data.write_all(rows.as_bytes()).ok()?
                        }
                    }
                    "226 done".into()
                }
                "MLST" | "SIZE" | "MDTM" if hidden => "550 no".into(),
                "MLST" if !self.ways.facts.is_empty() => match self.get(&real) {
                    Some(Thing::File(data)) => format!(
                        "250-Here\r\n type=file;size={};modify=20231114221320; {arg}\r\n250 end",
                        data.len()
                    ),
                    Some(_) => format!("250-Here\r\n type=dir; {arg}\r\n250 end"),
                    None => "550 no".into(),
                },
                "SIZE" => match self.get(&real) {
                    Some(Thing::File(data)) => format!("213 {}", data.len()),
                    _ => "550 no".into(),
                },
                "MDTM" => match self.get(&real) {
                    Some(Thing::File(..)) => "213 20231114221320".into(),
                    _ => "550 no".into(),
                },
                "MFMT" => "213 ok".into(),
                "MKD" => {
                    self.things.lock().unwrap().insert(own, Thing::Folder);
                    "257 ok".into()
                }
                "DELE" => match self.get(&own) {
                    Some(Thing::Link(_)) if !self.ways.unlink => "550 failed".into(),
                    Some(Thing::File(..) | Thing::Link(_)) => {
                        self.things.lock().unwrap().remove(&own);
                        "250 ok".into()
                    }
                    _ => "550 Is a directory".into(),
                },
                "RMD" => {
                    let inside = format!("{own}/");
                    let full =
                        |t: &BTreeMap<_, _>| t.keys().any(|k: &String| k.starts_with(&inside));
                    let mut things = self.things.lock().unwrap();
                    match things.get(&own) {
                        Some(Thing::Folder) if full(&things) => self.ways.refusals[1].into(),
                        Some(Thing::Folder) => {
                            things.remove(&own);
                            "250 ok".into()
                        }
                        _ => self.ways.refusals[0].into(),
                    }
                }
                _ => "502 unknown".into(),
            };
            output.write_all(format!("{reply}\r\n").as_bytes()).ok()?;
        }
    }
}
fn site(ways: Ways) -> (Arc<Site>, Profile) {
    let site = Site::new(ways);
    let port = site.start();
    (site, login("me", port))
}

#[test]
fn ftp_delete_keeps_what_is_behind_a_link() {
    let vague = ["550 Failed.", "550 Failed."];
    let quiet = Ways {
        list: "",
        refusals: vague,
        ..PYFTPDLIB
    };
    let listed = Ways {
        facts: "",
        list: "d",
        ..PYFTPDLIB
    };
    for (what, ways, complete) in [
        ("LIST shows links", PYFTPDLIB, true),
        (
            "MLSD marks links",
            Ways {
                marks: true,
                list: "",
                ..PYFTPDLIB
            },
            true,
        ),
        (
            "PWD names the target",
            Ways {
                physical: true,
                // This server looks behind the link before it refuses.
                refusals: ["550 Directory not empty."; 2],
                ..quiet
            },
            true,
        ),
        ("the reason of RMD tells it", listed, true),
        (
            "LIST only, links hidden",
            Ways {
                refusals: vague,
                ..listed
            },
            true,
        ),
        ("nothing tells it", quiet, false),
        (
            "nothing tells it and the link stays",
            Ways {
                unlink: false,
                ..quiet
            },
            false,
        ),
    ] {
        let (site, p) = site(ways);
        let rig = Rig::new(ftp(&p, "secret"), None);
        let error = delete(&rig, "/home/x");
        assert!(site.has("/keep/safe"), "{what}: {error:?}");
        assert_eq!(error.is_none(), complete, "{what}: {error:?}");
        assert_eq!(!site.has("/home/x"), complete, "{what}");
        if let Some(e) = error {
            assert!(e.contains("a link"), "{what}: {e}");
            assert!(site.has("/home/x/a") && site.has("/home/x/sub/b"), "{what}");
        }
    }
}
#[test]
fn ftp_delete_of_a_chosen_link_keeps_its_target() {
    let (site, p) = site(PYFTPDLIB);
    let rig = Rig::new(ftp(&p, "secret"), None);
    assert_eq!(delete(&rig, "/home/x/out"), None);
    assert!(!site.has("/home/x/out") && site.has("/keep/safe") && site.has("/home/x/a"));
}
#[test]
fn ftp_download_does_not_run_in_circles() {
    for ways in [
        PYFTPDLIB,
        Ways {
            facts: "",
            ..PYFTPDLIB
        },
        // Nothing shows that it is a link, except where PWD ends up.
        Ways {
            list: "",
            physical: true,
            ..PYFTPDLIB
        },
    ] {
        let (_site, p) = site(ways);
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(ftp(&p, "secret"), None);
        let (done, _) = rig.transfer("x", down("/home/x", true, dir.path()), &[]);
        assert!(done.is_ok(), "{done:?}");
        assert_eq!(fs::read(dir.path().join("x/sub/b")).unwrap(), b"old");
        assert!(!dir.path().join("x/sub/up/sub/up").exists());
    }
}
#[test]
fn ftp_download_stops_in_a_circle_that_nothing_shows() {
    let (_site, p) = site(Ways {
        list: "d",
        ..PYFTPDLIB
    });
    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new(ftp(&p, "secret"), None);
    let e = rig
        .transfer("x", down("/home/x", true, dir.path()), &[])
        .0
        .unwrap_err();
    assert!(e.contains("contain itself"), "{e}");
    assert_eq!(fs::read(dir.path().join("x/sub/b")).unwrap(), b"old");
    assert_eq!(fs::read(dir.path().join("x/out/safe")).unwrap(), b"old");
    assert!(!dir.path().join("x/sub/up/sub/up").exists());
}
#[test]
fn ftp_asks_when_the_server_hides_whether_a_file_exists() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["there", "fresh"] {
        fs::write(dir.path().join(name), "new").unwrap();
    }
    for facts in [PYFTPDLIB.facts, ""] {
        let (site, p) = site(Ways { facts, ..PYFTPDLIB });
        let mut remote = ftp(&p, "secret");
        assert_eq!(remote.presence("/drop/there").unwrap(), Presence::Unknown);
        assert_eq!(remote.presence("/home/x/no").unwrap(), Presence::Missing);
        let e = remote
            .upload(
                "/drop/there",
                &mut &b"new"[..],
                3,
                false,
                &Default::default(),
            )
            .unwrap_err();
        assert!(e.to_string().contains("cannot see whether"), "{e}");
        assert!(remote.rename("/home/x/a", "/drop/there").is_err());
        assert_eq!(site.text("/drop/there"), b"old");

        let mut rig = Rig::new(remote, None);
        let from = dir.path().join("there");
        let mut send = |to: &str, answers: &[_]| rig.transfer("there", up(&from, to), answers);
        let (done, asked) = send("/drop", &[(Choice::Skip, false)]);
        assert_eq!(
            (done.unwrap(), asked),
            ("0 files, 1 skipped".into(), vec!["there".into()])
        );
        assert_eq!(site.text("/drop/there"), b"old");
        let (done, _) = send("/drop", &[(Choice::Overwrite, false)]);
        done.unwrap();
        assert_eq!(site.text("/drop/there"), b"new");
        // A folder that this session made is known as a folder.
        let tree = dir.path().join("tree");
        fs::create_dir_all(&tree).unwrap();
        fs::write(tree.join("one"), "1").unwrap();
        for text in ["1 file", "0 files, 1 skipped"] {
            let (done, _) = rig.transfer("tree", up(&tree, "/home"), &[(Choice::Skip, false)]);
            assert_eq!(done.unwrap(), text);
        }
        let mut send = |to: &str, answers: &[_]| rig.transfer("there", up(&from, to), answers);
        // A readable folder answers the question itself.
        assert_eq!(send("/home/x", &[]).1.len(), 0);
        assert_eq!(site.text("/home/x/there"), b"new");
    }
}
/// Overwrite `path` with "new text".
fn overwrite(remote: &mut Box<dyn Remote>, path: &str) -> std::result::Result<u64, String> {
    let p = Progress::default();
    let done = remote.upload(path, &mut &b"new text"[..], 8, true, &p);
    done.map_err(|e| format!("{e:#}"))
}
fn temporary(site: &Site) -> Vec<String> {
    let things = site.things.lock().unwrap();
    let names = things.keys().filter(|k| k.contains(".signalmast-"));
    names.cloned().collect()
}
#[test]
fn ftp_keeps_the_old_file_until_the_new_one_is_complete() {
    let a = "/home/x/a";
    for facts in [PYFTPDLIB.facts, ""] {
        let (site, p) = site(Ways { facts, ..PYFTPDLIB });
        let rule = |r: Rules| *site.rules.lock().unwrap() = r;
        let mut remote = ftp(&p, "secret");
        for broken in [
            Rules {
                cut: Some(3),
                ..RULES
            },
            Rules {
                lose: Some(3),
                ..RULES
            },
        ] {
            rule(broken);
            assert!(overwrite(&mut remote, a).is_err());
            assert_eq!(site.text(a), b"old");
            assert!(temporary(&site).is_empty(), "{:?}", temporary(&site));
        }
        // An ordinary server, one that does not rename over a file, and one that takes no
        // hidden names.
        for rules in [
            RULES,
            Rules {
                careful: true,
                ..RULES
            },
            Rules {
                visible: true,
                ..RULES
            },
        ] {
            rule(rules);
            site.things
                .lock()
                .unwrap()
                .insert(a.into(), Thing::File(b"old".to_vec()));
            assert_eq!(overwrite(&mut remote, a), Ok(8));
            assert_eq!(site.text(a), b"new text");
            assert!(temporary(&site).is_empty());
        }
    }
}
#[test]
fn ftp_deletes_the_old_file_only_when_the_new_one_can_take_its_name() {
    let a = "/home/x/a";
    {
        // Nothing can be renamed.
        let (site, p) = site(PYFTPDLIB);
        site.rules.lock().unwrap().fixed = true;
        let mut remote = ftp(&p, "secret");
        let e = overwrite(&mut remote, a).unwrap_err();
        assert!(e.contains("The old file is unchanged"), "{e}");
        assert_eq!(site.text(a), b"old");
        assert!(temporary(&site).is_empty());
        // The next try writes over the file.
        assert_eq!(overwrite(&mut remote, a), Ok(8));
        assert_eq!(site.text(a), b"new text");
    }
    // The old file cannot be deleted. The user hears where it is.
    let (cautious, p) = site(PYFTPDLIB);
    *cautious.rules.lock().unwrap() = Rules {
        careful: true,
        keeps: true,
        ..RULES
    };
    let e = overwrite(&mut ftp(&p, "secret"), a).unwrap_err();
    let left = temporary(&cautious);
    assert!(left.len() == 1 && e.contains(&left[0]), "{e}");
    assert_eq!(
        (cautious.text(a), cautious.text(&left[0])),
        (b"new text".to_vec(), b"old".to_vec())
    );
    // The last step fails, and so does the way back. Neither file may get lost.
    let (site, p) = site(PYFTPDLIB);
    site.rules.lock().unwrap().never = "/home/x/a";
    let e = overwrite(&mut ftp(&p, "secret"), a).unwrap_err();
    let left = temporary(&site);
    assert_eq!(left.len(), 2);
    assert!(crate::stage::matters(&e), "{e}");
    assert!(left.iter().all(|name| e.contains(name)), "{e}");
    let mut texts = [site.text(&left[0]), site.text(&left[1])];
    texts.sort();
    assert_eq!(texts, [b"new text".to_vec(), b"old".to_vec()]);
}
#[test]
fn ftp_overwrites_through_links_and_keeps_permissions() {
    let (site, p) = site(PYFTPDLIB);
    let link = Thing::Link("/keep/safe");
    site.things.lock().unwrap().insert("/home/l".into(), link);
    let mut remote = ftp(&p, "secret");
    assert_eq!(overwrite(&mut remote, "/home/l"), Ok(8));
    assert!(matches!(site.get("/home/l"), Some(Thing::Link(_))));
    assert_eq!(site.text("/keep/safe"), b"new text");
    site.rules.lock().unwrap().cut = Some(3);
    let e = overwrite(&mut remote, "/home/l").unwrap_err();
    assert!(e.contains("l on the server may be incomplete"), "{e}");

    let private = Rules {
        mode: "-rwx------",
        chmod: true,
        ..RULES
    };
    *site.rules.lock().unwrap() = private;
    site.log.lock().unwrap().clear();
    let mut remote = ftp(&p, "secret");
    assert_eq!(overwrite(&mut remote, "/home/x/a"), Ok(8));
    let log = site.log.lock().unwrap().clone();
    let mode = log.iter().position(|l| l.starts_with("SITE CHMOD 700 "));
    let last = log.iter().rposition(|l| l.starts_with("STOR "));
    assert!(mode.unwrap() < last.unwrap(), "{log:?}");
    assert!(!log.contains(&"STOR /home/x/a".to_string()), "{log:?}");
    // Without CHMOD only a write over the file keeps them.
    site.rules.lock().unwrap().chmod = false;
    let mut remote = ftp(&p, "secret");
    assert_eq!(overwrite(&mut remote, "/home/x/a"), Ok(8));
    assert_eq!(site.logged("STOR /home/x/a"), 1);
}
#[test]
fn ftp_keeps_the_modified_time() {
    for facts in [PYFTPDLIB.facts, ""] {
        let (site, p) = site(Ways { facts, ..PYFTPDLIB });
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("old.txt");
        fs::write(&local, "x").unwrap();
        stamp(&local, 1_600_000_000);
        let mut rig = Rig::new(ftp(&p, "secret"), None);
        rig.transfer("old.txt", up(&local, "/home"), &[]).0.unwrap();
        assert_eq!(site.logged("MFMT 20200913122640 /home/old.txt"), 1);
        // The browser passes on what the listing told.
        let mut one = down("/home/x/a", false, dir.path());
        if let Kind::Download { modified, .. } = &mut one {
            *modified = (!facts.is_empty()).then_some(1_700_000_000)
        }
        rig.transfer("a", one, &[]).0.unwrap();
        rig.transfer("x", down("/home/x", true, dir.path()), &[])
            .0
            .unwrap();
        for name in ["a", "x/a"] {
            assert_eq!(
                time(&dir.path().join(name)),
                1_700_000_000,
                "{name} {facts}"
            );
        }
    }
}
#[test]
fn implicit_tls_has_its_own_port_and_old_profiles_do_not_use_it() {
    let old: Profile =
        serde_json::from_str(r#"{"name":"a","kind":"Ftp","host":"h","ftp_tls":true}"#).unwrap();
    assert!(old.ftp_tls && !old.ftp_implicit);
    // A server that speaks plain FTP gets no login.
    let (site, mut p) = site(PYFTPDLIB);
    p.ftp_implicit = true;
    let login = Login::new(Zeroizing::new("secret".into()), false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    p.port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        let _ = tcp.write_all(b"220 plain\r\n");
        let _ = tcp.read(&mut [0; 512]);
    });
    let e = crate::ftp::connector(&p, login)(&NoAnswer).err().unwrap();
    assert!(e.to_string().contains("explicit TLS"), "{e:#}");
    assert_eq!(site.logged("USER"), 0);
}

#[test]
fn sftp_reads_files_with_a_false_size_but_reports_truncation() {
    let disk = disk();
    for path in ["/proc", "/sys"] {
        folder(&disk, path);
    }
    let set = |path: &str, claim: u64, sticky: bool| {
        file(&disk, path, b"Linux version");
        let mut disk = at(&disk);
        let n = disk.nodes.get_mut(path).unwrap();
        (n.claim, n.sticky) = (Some(claim), sticky);
    };
    set("/proc/version", 4096, true);
    set("/sys/state", 4096, true);
    set("/proc/empty", 0, true);
    set("/home/shrunk", 4096, false);
    set("/home/broken", 4096, true);
    link(&disk, "/home/version", "/proc/version");
    link(&disk, "/proc/fake", "/home/broken");
    let mut sftp = client(&disk);
    let mut get = |path: &str| {
        let mut out = Vec::new();
        let p = Progress::default();
        sftp.download(path, &mut out, &p).map(|n| (n, out))
    };
    for path in [
        "/proc/version",
        "/sys/state",
        "/proc/empty",
        "/home/shrunk",
        "/home/version",
    ] {
        assert_eq!(get(path).expect(path), (13, b"Linux version".to_vec()));
    }
    for path in ["/home/broken", "/proc/fake"] {
        let e = get(path).unwrap_err().to_string();
        assert!(e.contains("too early, after 13 of 4096 bytes"), "{e}");
    }
}
#[test]
fn sftp_keeps_the_modified_time() {
    let disk = disk();
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("a"), sample(70_000)).unwrap();
    stamp(&src.join("a"), 1_600_000_000);
    let mut rig = Rig::sftp(&disk);
    rig.transfer("src", up(&src, "/home"), &[]).0.unwrap();
    assert_eq!(at(&disk).nodes["/home/src/a"].time, 1_600_000_000);
    assert_eq!(data(&disk, "/home/src/a").unwrap(), sample(70_000));
    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    rig.transfer("src", down("/home/src", true, &to), &[])
        .0
        .unwrap();
    assert_eq!(time(&to.join("src/a")), 1_600_000_000);
}

type Ui = Harness<'static, Browser>;
fn ui(browser: Browser) -> Ui {
    Harness::builder()
        .with_size([700., 560.])
        .build_ui_state(|ui, b: &mut Browser| b.show(ui), browser)
}
#[track_caller]
fn until(h: &mut Ui, what: &str, f: impl Fn(&mut Ui) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f(h) {
        assert!(
            Instant::now() < end,
            "no {what}\n{:?}",
            h.kittest_state().root()
        );
        thread::sleep(Duration::from_millis(10));
        h.step();
    }
    h.step();
    h.step();
}
fn shows(h: &mut Ui, text: &str) {
    until(h, text, |h| {
        h.query_all_by_label_contains(text).next().is_some()
    })
}
fn click(h: &mut Ui, label: &str) {
    h.get_by_role_and_label(Role::Button, label)
        .simulate_click();
    h.step();
    h.step();
}
/// The local copy of the only file that is being edited.
fn copy_of(h: &Ui) -> PathBuf {
    let mut found = h.state().copies();
    assert_eq!(found.len(), 1, "{found:?}");
    found.remove(0)
}
/// A connector that takes the password "right" and counts connections and questions.
fn guarded(fake: &Fake, login: &Login, counts: &Arc<[AtomicUsize; 2]>) -> impl Fn() -> Connector {
    let (fake, login, counts) = (fake.clone(), login.clone(), counts.clone());
    move || {
        let (fake, login, counts) = (fake.clone(), login.clone(), counts.clone());
        Box::new(move |ask| {
            counts[0].fetch_add(1, Ordering::Relaxed);
            let mut secret = login.get().1;
            if secret.is_empty() {
                counts[1].fetch_add(1, Ordering::Relaxed);
                secret = ask.ask("Password: ", true)?;
                login.offer("", &secret);
            }
            ensure!(secret.as_str() == "right", "Login failed");
            login.prove();
            Ok(Box::new(fake) as Box<dyn Remote>)
        })
    }
}
fn lose(h: &mut Ui, fake: &Fake) {
    fake.down.store(1, Ordering::Relaxed);
    click(h, "Refresh");
    shows(h, "Not connected");
    fake.down.store(0, Ordering::Relaxed);
}
#[test]
fn reconnect_reuses_only_a_login_that_worked() {
    let (fake, login, counts) = (Fake::new(), Login::default(), Arc::default());
    let mut h = ui(Browser::server(
        "Test",
        login.clone(),
        guarded(&fake, &login, &counts),
    ));
    let answer = |h: &mut Ui, text: &str| {
        shows(h, "Password:");
        h.input_mut().events.push(egui::Event::Text(text.into()));
        h.step();
        h.press_key(egui::Key::Enter);
        h.step();
    };
    answer(&mut h, "wrong");
    shows(&mut h, "Login failed");
    // The wrong password is not tried again.
    click(&mut h, "Reconnect");
    answer(&mut h, "right");
    shows(&mut h, "alpha.txt");
    lose(&mut h, &fake);
    click(&mut h, "Reconnect");
    shows(&mut h, "alpha.txt");
    assert_eq!(counts[0].load(Ordering::Relaxed), 3);
    assert_eq!(counts[1].load(Ordering::Relaxed), 2);
    // Closing the tab forgets it.
    drop(h);
    assert!(login.get().1.is_empty());
}
#[test]
fn a_locked_vault_takes_the_login_and_the_tab_keeps_folder_and_edits() {
    let fake = Fake::new();
    let name = "vault edit.txt";
    let mut entry = fake.nodes.lock().unwrap()["/srv/zeta/inner.txt"].clone();
    entry.name = name.into();
    let path = format!("/srv/zeta/{name}");
    fake.nodes.lock().unwrap().insert(path.clone(), entry);
    let counts: Arc<[AtomicUsize; 2]> = Arc::default();
    let vault = || Login::new(Zeroizing::new("right".into()), true);
    let first = vault();
    let make = guarded(&fake, &first, &counts);
    let mut h = ui(Browser::server("Test", first.clone(), make));
    shows(&mut h, "alpha.txt");
    h.state_mut().go_to("/srv/zeta");
    shows(&mut h, name);
    click(&mut h, name);
    h.press_key(egui::Key::Enter);
    shows(&mut h, "Each save uploads it");
    let local = copy_of(&h);

    // With an open vault, Reconnect needs nothing.
    lose(&mut h, &fake);
    click(&mut h, "Reconnect");
    shows(&mut h, name);
    assert!(!h.state_mut().wants_login());
    assert_eq!(counts[0].load(Ordering::Relaxed), 2);

    lose(&mut h, &fake);
    assert!(h.state_mut().vault_locked());
    assert!(first.get().1.is_empty());
    fs::write(&local, "changed while offline").unwrap();
    until(&mut h, "unsaved edit", |h| {
        h.state().unsaved_edits() == ["vault edit.txt"]
    });
    click(&mut h, "Reconnect");
    assert!(h.state_mut().wants_login());
    assert_eq!(counts[0].load(Ordering::Relaxed), 2);

    // The app unlocks the vault and starts the session again.
    let second = vault();
    let make = guarded(&fake, &second, &counts);
    let next = Browser::server("Test", second.clone(), make);
    h.state_mut().resume(next);
    until(&mut h, "upload of the edit", |h| {
        h.state().unsaved_edits().is_empty()
    });
    assert_eq!(h.state().current(), "/srv/zeta");
    assert_eq!(fake.nodes.lock().unwrap()[&path].size, Some(21));
    assert_eq!(counts[1].load(Ordering::Relaxed), 0);
}
#[test]
fn a_file_that_is_too_large_to_edit_offers_the_download() {
    let fake = Fake::new();
    let size = Some(300 * 1024 * 1024);
    fake.nodes
        .lock()
        .unwrap()
        .get_mut("/srv/beta.txt")
        .unwrap()
        .size = size;
    let f = fake.clone();
    let mut h = ui(Browser::remote(
        "Test",
        Box::new(move |_| Ok(Box::new(f) as Box<dyn Remote>)),
    ));
    shows(&mut h, "beta.txt");
    click(&mut h, "beta.txt");
    h.press_key(egui::Key::Enter);
    shows(&mut h, "This file is larger than 256");
    assert!(h.query_by_label("Download it instead").is_some());
}

fn lab(name: &str) -> PathBuf {
    PathBuf::from(std::env::var(name).unwrap_or_else(|_| panic!("{name} names the lab folder")))
}
/// Upload, download and delete next to links. `there` is the same folder on this computer.
fn exercise(rig: &mut Rig, root: &str, there: &Path, gnu: bool) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("sent");
    fs::create_dir_all(src.join("deep")).unwrap();
    fs::write(src.join("deep/big é.bin"), sample(3_000_001)).unwrap();
    fs::write(src.join("empty"), "").unwrap();
    stamp(&src.join("deep/big é.bin"), 1_600_000_000);
    let (done, asked) = rig.transfer("sent", up(&src, root), &[]);
    assert_eq!((done.unwrap(), asked.len()), ("2 files".into(), 0));
    let big = there.join("sent/deep/big é.bin");
    assert_eq!(fs::read(&big).unwrap(), sample(3_000_001));
    if !gnu {
        assert_eq!(time(&big), 1_600_000_000);
    }
    let skip = [(Choice::Skip, true)];
    let (done, _) = rig.transfer("sent", up(&src, root), &skip);
    assert_eq!(done.unwrap(), "0 files, 2 skipped");

    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    let (done, _) = rig.transfer("sent", down(&format!("{root}/sent"), true, &to), &[]);
    done.unwrap();
    assert_eq!(
        fs::read(to.join("sent/deep/big é.bin")).unwrap(),
        sample(3_000_001)
    );
    let (done, _) = rig.transfer("x", down(&format!("{root}/x"), true, &to), &[]);
    println!("download with links: {done:?}");
    assert_eq!(fs::read(to.join("x/sub/b")).unwrap(), b"old");
    assert_eq!(time(&to.join("x/a")), 1_700_000_000);
    assert!(!to.join("x/sub/up/sub/up").exists());

    let error = delete(rig, &format!("{root}/x"));
    if gnu {
        // This server refuses to delete a link to a folder.
        assert!(error
            .unwrap()
            .contains("Nothing behind the link was deleted"));
    } else {
        assert_eq!(error, None);
        assert!(!there.join("x").exists());
    }
    assert_eq!(fs::read(there.join("keep/safe")).unwrap(), b"old");
}
fn live_ftp(folder: &Path, mode: &str, blind: bool) {
    let info: serde_json::Value =
        serde_json::from_slice(&fs::read(folder.join("ftp.json")).unwrap()).unwrap();
    let mut p = login("lab", info[mode]["port"].as_u64().unwrap() as u16);
    p.ftp_tls = mode == "explicit";
    p.ftp_implicit = mode == "implicit";
    let there = folder.join(mode);
    let mut remote = ftp(&p, "correct horse");
    println!("{mode}: {:?}", remote.list("/x").unwrap());
    if blind {
        assert_eq!(remote.presence("/drop/there").unwrap(), Presence::Unknown);
    }
    let mut rig = Rig::new(remote, None);
    let dir = tempfile::tempdir().unwrap();
    let new = dir.path().join("there");
    fs::write(&new, "new").unwrap();
    for (choice, text) in [(Choice::Skip, "old"), (Choice::Overwrite, "new")] {
        let (done, asked) = rig.transfer("there", up(&new, "/drop"), &[(choice, false)]);
        done.unwrap();
        assert_eq!(asked, ["there"]);
        assert_eq!(fs::read_to_string(there.join("drop/there")).unwrap(), text);
    }
    exercise(&mut rig, "", &there, false);
}
/// Set SIGNALMAST_TEST_CA to ca.pem of the same folder.
#[test]
#[ignore = "requires tests/lab/files_lab.py, SIGNALMAST_FTP_LAB and SIGNALMAST_TEST_CA"]
fn live_ftp_and_both_kinds_of_tls() {
    let folder = lab("SIGNALMAST_FTP_LAB");
    for mode in ["plain", "explicit", "implicit"] {
        live_ftp(&folder, mode, true);
    }
}
#[test]
#[ignore = "requires tests/lab/files_lab.py under Cygwin and SIGNALMAST_FTP_LINKS_LAB"]
fn live_ftp_with_symbolic_links() {
    live_ftp(&lab("SIGNALMAST_FTP_LINKS_LAB"), "plain", true);
}
/// GNU inetutils ftpd with anonymous access.
#[test]
#[ignore = "requires tests/lab/ftpd.sh and SIGNALMAST_FTPD_LAB"]
fn live_gnu_ftpd() {
    let folder = lab("SIGNALMAST_FTPD_LAB");
    let port = fs::read_to_string(folder.join("port")).unwrap();
    let mut remote = ftp(
        &login("anonymous", port.trim().parse().unwrap()),
        "lab@example.org",
    );
    println!("{:?}", remote.list("/files/x").unwrap());
    assert_eq!(remote.presence("/files/x/no").unwrap(), Presence::Missing);
    let mut rig = Rig::new(remote, None);
    exercise(&mut rig, "/files", &folder.join("home/ftp/files"), true);
}

fn sftp_profile(folder: &Path, key: &str) -> Profile {
    let port = fs::read_to_string(folder.join("port")).unwrap();
    let mut p = login(
        &std::env::var("USERNAME").unwrap(),
        port.trim().parse().unwrap(),
    );
    p.identity = folder.join(key).display().to_string();
    p
}
#[test]
#[ignore = "requires tests/lab/sshd.sh, SIGNALMAST_SSHD_LAB, SIGNALMAST_TEST_KNOWN_HOSTS and SIGNALMAST_TEST_ASKPASS"]
fn live_openssh_sftp() {
    use super::ssh;
    let folder = lab("SIGNALMAST_SSHD_LAB");
    let root = fs::read_to_string(folder.join("remote")).unwrap();
    let root = root.trim();
    let p = sftp_profile(&folder, "id");
    let start = ssh::subsystem(&p).unwrap();
    let expected = crate::askpass::Expected::new(&p, &start.0, &start.1);
    let mut rig = Rig::start(Box::new(move |link| {
        ssh::connect(start, Login::default(), expected, link)
    }));
    let dir = tempfile::tempdir().unwrap();
    for path in ["/proc/version".into(), format!("{root}/version")] {
        let (done, _) = rig.transfer("version", down(&path, false, dir.path()), &[]);
        done.unwrap();
        let text = fs::read_to_string(dir.path().join("version")).unwrap();
        assert!(text.contains("CYGWIN"), "{text}");
        fs::remove_file(dir.path().join("version")).unwrap();
    }
    exercise(&mut rig, root, &folder.join("tree"), false);
}
#[test]
#[ignore = "requires tests/lab/sshd.sh, SIGNALMAST_SSHD_LAB, SIGNALMAST_TEST_KNOWN_HOSTS and SIGNALMAST_TEST_ASKPASS"]
fn live_openssh_reconnect_keeps_login_folder_and_edits() {
    let folder = lab("SIGNALMAST_SSHD_LAB");
    let root = fs::read_to_string(folder.join("remote")).unwrap();
    let path = format!("{}/keep", root.trim());
    let there = folder.join("tree/keep/live edit.txt");
    fs::write(&there, "before").unwrap();
    let p = sftp_profile(&folder, "locked");
    let mut h = ui(Browser::new(&p, Login::default()).unwrap());
    shows(&mut h, "passphrase");
    h.input_mut()
        .events
        .push(egui::Event::Text("lab passphrase".into()));
    h.step();
    h.press_key(egui::Key::Enter);
    h.state_mut().go_to(&path);
    shows(&mut h, "live edit.txt");
    click(&mut h, "live edit.txt");
    h.press_key(egui::Key::Enter);
    shows(&mut h, "Each save uploads it");
    let local = copy_of(&h);

    fs::write(folder.join("drop"), "").unwrap();
    until(&mut h, "end of the session", |_| {
        !folder.join("drop").exists()
    });
    // An idle tab notices the loss when this save cannot be uploaded.
    fs::write(&local, "changed while offline").unwrap();
    shows(&mut h, "Not connected");
    until(&mut h, "unsaved edit", |h| {
        h.state().unsaved_edits() == ["live edit.txt"]
    });
    click(&mut h, "Reconnect");
    until(&mut h, "upload", |h| {
        assert!(h.query_all_by_label_contains("passphrase").next().is_none());
        h.state().unsaved_edits().is_empty()
    });
    assert_eq!(h.state().current(), path);
    assert_eq!(fs::read_to_string(&there).unwrap(), "changed while offline");
}
