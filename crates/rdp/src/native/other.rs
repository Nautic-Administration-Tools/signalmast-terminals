//! Systems without an embedded client.
use super::*;
pub struct Host;
impl Host {
    pub fn new(
        _: RawWindowHandle,
        _: &Profile,
        _: [i32; 4],
        _: Option<&str>,
        _: &egui::Context,
    ) -> Result<Self> {
        bail!("Use External client on this platform.")
    }
    pub fn attach(&mut self, _: RawWindowHandle) -> bool {
        false
    }
    pub fn park(&mut self) -> Result<()> {
        self.hide();
        Ok(())
    }
    pub fn focused(&self) -> bool {
        false
    }
    pub fn released(&self) -> bool {
        false
    }
    pub fn release(&self) {}
    pub fn focus(&self) {}
    pub fn enable(&self, _: bool) {}
    pub fn cut(&self, _: &[[i32; 4]]) {}
    pub fn state(&mut self) -> State {
        State::Connecting
    }
    pub fn settle(&mut self) -> bool {
        false
    }
    pub fn place(&mut self, _: [i32; 4]) {}
    pub fn hide(&mut self) {}
}
