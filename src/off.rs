//! What stands in for a module that this build leaves out. See `[features]` in Cargo.toml.
//! Sessions of such a type fail with a clear message, and nothing else of the app changes.
use super::*;

/// Whether this build can open the session. The error names the missing module.
pub fn check(kind: Kind) -> anyhow::Result<()> {
    let missing = match kind {
        Kind::Rdp => cfg!(not(feature = "rdp")),
        Kind::Vnc => cfg!(not(feature = "vnc")),
        Kind::Mosh => cfg!(not(feature = "mosh")),
        Kind::Xdmcp => cfg!(not(feature = "x11")),
        _ => false,
    };
    anyhow::ensure!(
        !missing,
        "This copy of Signalmast Terminals was built without {}",
        kind.label()
    );
    Ok(())
}

/// A session that cannot exist, because `check` comes first.
#[allow(unused_macros)]
macro_rules! never {
    ($name:ident) => {
        #[derive(Clone, Copy)]
        pub enum $name {}
        impl $name {
            pub fn exited(&self) -> bool {
                match *self {}
            }
            #[allow(dead_code)]
            pub fn show(&mut self, _: &mut egui::Ui) {
                match *self {}
            }
        }
    };
}

#[cfg(not(feature = "rdp"))]
pub mod rdp {
    use super::*;
    never!(Rdp);
    impl Rdp {
        pub fn new(_: &Profile) -> Self {
            unreachable!()
        }
        pub fn with_password(p: &Profile, _: zeroize::Zeroizing<String>) -> Self {
            Self::new(p)
        }
        pub fn hide(&mut self) {
            match *self {}
        }
        pub fn focus(&mut self) {
            match *self {}
        }
        pub fn park(&mut self) -> anyhow::Result<()> {
            match *self {}
        }
        pub fn cut(&mut self, _: &egui::Context) {
            match *self {}
        }
        pub fn show_in(&mut self, _: &mut egui::Ui, _: RawWindowHandle, _: bool) {
            match *self {}
        }
    }
}
#[cfg(not(feature = "vnc"))]
pub mod vnc {
    use super::*;
    never!(Vnc);
    impl Vnc {
        pub fn new(_: &Profile, _: zeroize::Zeroizing<String>) -> Self {
            unreachable!()
        }
    }
}
#[cfg(not(feature = "mosh"))]
pub mod mosh {
    use super::*;
    pub fn finish() {}
    pub fn connect(p: &Profile, _: zeroize::Zeroizing<String>) -> anyhow::Result<link::Link> {
        check(p.kind)?;
        unreachable!()
    }
}
#[cfg(not(feature = "x11"))]
pub mod x11 {
    use super::*;
    never!(Desktop);
    impl Desktop {
        pub fn new(_: &Profile, _: bool) -> Self {
            unreachable!()
        }
    }
    pub fn xauth() {}
    /// Sessions use the X server that DISPLAY names, as with the setting for that.
    pub fn built_in() -> bool {
        false
    }
    #[derive(Clone, Copy)]
    pub enum Display {}
    impl Display {
        pub fn open(_: &str, _: bool) -> anyhow::Result<Self> {
            anyhow::bail!("This copy of Signalmast Terminals was built without the X server")
        }
        pub fn env(&self) -> Vec<(String, String)> {
            match *self {}
        }
        pub fn options(&mut self, _: &mut Vec<String>) -> anyhow::Result<Option<PathBuf>> {
            match *self {}
        }
        pub fn windows(&self) -> Vec<(u32, String)> {
            match *self {}
        }
        pub fn ended(&self) -> bool {
            match *self {}
        }
        pub fn activate(&self, _: u32) {
            match *self {}
        }
        pub fn close(&self, _: u32) {
            match *self {}
        }
    }
}
#[cfg(not(feature = "tools"))]
pub mod tools {
    use super::*;
    pub const NAMES: [&str; 7] = [""; 7];
    #[derive(Default)]
    pub struct Toolbox {
        pub open: bool,
    }
    impl Toolbox {
        pub fn choose(&mut self, _: usize) {}
        pub fn suggest(&mut self, _: &str) {}
        pub fn check(&mut self, _: &str, _: u16) {}
        pub fn show(&mut self, _: &egui::Context) {
            self.open = false
        }
    }
}
#[cfg(not(feature = "tools"))]
pub mod servers {
    use super::*;
    #[derive(Default)]
    pub struct Servers {
        pub open: bool,
        pub folder: String,
    }
    impl Servers {
        pub fn show(&mut self, _: &egui::Context) -> bool {
            self.open = false;
            false
        }
        pub fn active(&self) -> String {
            String::new()
        }
        pub fn poll(&mut self) {}
        pub fn stop_all(&mut self) {}
    }
}
