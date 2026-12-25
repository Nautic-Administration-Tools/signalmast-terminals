//! Keeps the three servers running for independent clients. Start it with tests/lab/serve.py.
//! SIGNALMAST_SERVE_DIR is a new folder: `share` in it is served, and `ready.json` tells the ports
//! and the login. The servers stop when the file `stop` appears, or after ten minutes.
use super::*;
use std::{fs, thread, time::Instant};

#[test]
#[ignore = "requires SIGNALMAST_SERVE_DIR and clients, see tests/lab/serve.py"]
fn serve_for_independent_clients() {
    let dir = PathBuf::from(std::env::var("SIGNALMAST_SERVE_DIR").unwrap());
    let login = Login::new().unwrap();
    let ctx = egui::Context::default();
    let running: Vec<_> = Service::ALL
        .into_iter()
        .map(|service| {
            let plan = Plan {
                service,
                folder: dir.join("share"),
                rules: Rules {
                    uploads: true,
                    replace: false,
                    largest: 100_000_000,
                },
                address: std::net::Ipv4Addr::LOCALHOST.into(),
                port: 0,
                login: Some(login.clone()),
                anonymous: true,
            };
            start(plan, &ctx).map_err(|f| f.text).unwrap()
        })
        .collect();
    let ready = serde_json::json!({
        "tftp": running[0].address.port(),
        "ftp": running[1].address.port(),
        "http": running[2].address.port(),
        "user": login.user,
        "password": *login.password,
    });
    fs::write(dir.join("ready.tmp"), ready.to_string()).unwrap();
    fs::rename(dir.join("ready.tmp"), dir.join("ready.json")).unwrap();
    let start = Instant::now();
    while !dir.join("stop").exists() && start.elapsed() < Duration::from_secs(600) {
        thread::sleep(Duration::from_millis(100));
    }
    for r in &running {
        println!("{}", r.shared.lines().join("\n"));
    }
}
