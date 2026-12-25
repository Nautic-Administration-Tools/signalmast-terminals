//! Every line icon of the app, drawn as shapes so that it is sharp at each size and follows the
//! theme. Signalmast uses signs from ships and harbors where they say what a button does.
use crate::protocol::Kind;
use eframe::egui::{vec2, Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind};
use std::f32::consts::TAU;

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Kind(Kind),
    Session,
    Split,
    Grid,
    Tunnel,
    Tools,
    Vault,
    Settings,
    Command,
    Help,
    Import,
    List,
    Side,
    Home,
    Plus,
    Down,
    Folder,
    Macro,
    Plug,
    Search,
    Pulse,
    Key,
    Power,
    Dots,
    Server,
    People,
    Plugin,
    Clock,
    Play,
    Spark,
}

/// Draws around a center, in points.
struct Pen<'a> {
    p: &'a Painter,
    c: Pos2,
    s: Stroke,
}
impl Pen<'_> {
    fn at(&self, (x, y): (f32, f32)) -> Pos2 {
        self.c + vec2(x, y)
    }
    fn line(&self, x: f32, y: f32, a: f32, b: f32) {
        self.p
            .line_segment([self.at((x, y)), self.at((a, b))], self.s);
    }
    fn path(&self, points: &[(f32, f32)]) {
        let points = points.iter().map(|&q| self.at(q)).collect();
        self.p.add(Shape::line(points, self.s));
    }
    fn shape(&self, points: &[(f32, f32)]) {
        let points = points.iter().map(|&q| self.at(q)).collect();
        self.p.add(Shape::closed_line(points, self.s));
    }
    /// Only for shapes without a dent.
    fn solid(&self, points: &[(f32, f32)]) {
        let points = points.iter().map(|&q| self.at(q)).collect();
        self.p
            .add(Shape::convex_polygon(points, self.s.color, Stroke::NONE));
    }
    fn ring(&self, x: f32, y: f32, r: f32) {
        self.p.circle_stroke(self.at((x, y)), r, self.s);
    }
    fn dot(&self, x: f32, y: f32, r: f32) {
        self.p.circle_filled(self.at((x, y)), r, self.s.color);
    }
    fn frame(&self, x: f32, y: f32, w: f32, h: f32) {
        let r = Rect::from_min_size(self.at((x, y)), vec2(w, h));
        self.p.rect_stroke(r, 2., self.s, StrokeKind::Middle);
    }
    fn block(&self, x: f32, y: f32, w: f32, h: f32) {
        let r = Rect::from_min_size(self.at((x, y)), vec2(w, h));
        self.p.rect_filled(r, 1., self.s.color);
    }
    /// Part of a circle, in degrees. Zero is right and 90 is down.
    fn arc(&self, x: f32, y: f32, r: f32, from: f32, to: f32) {
        let n = 14;
        let point = |i| {
            let a = (from + (to - from) * i as f32 / n as f32).to_radians();
            (x + r * a.cos(), y + r * a.sin())
        };
        self.path(&(0..=n).map(point).collect::<Vec<_>>())
    }
    /// Water between two sides.
    fn wave(&self, from: f32, to: f32, y: f32) {
        let n = 20;
        let point = |i| {
            let t = i as f32 / n as f32;
            (from + (to - from) * t, y - 1.5 * (t * TAU * 1.5).sin())
        };
        self.path(&(0..=n).map(point).collect::<Vec<_>>())
    }
    /// The body of a ship: its deck is at `y`.
    fn hull(&self, half: f32, y: f32, deep: f32) {
        self.shape(&[
            (-half, y),
            (half, y),
            (half * 0.62, y + deep),
            (-half * 0.62, y + deep),
        ])
    }
    /// A container on the hook of a crane.
    fn cargo(&self) {
        self.line(0., -9.5, 0., -6.5);
        self.path(&[(-6., -1.5), (0., -6.5), (6., -1.5)]);
        self.frame(-9., -1.5, 18., 10.);
        for x in [-4.5, 0., 4.5] {
            self.line(x, 1.5, x, 5.5)
        }
    }
}

/// Draw a line icon in a 20 point box around `c`.
pub fn glyph(p: &Painter, c: Pos2, icon: Icon, ink: Color32) {
    let s = Stroke::new(1.5_f32, ink);
    let d = Pen { p, c, s };
    match icon {
        Icon::Kind(_) => {}
        // A new ship in the harbor.
        Icon::Session => {
            d.shape(&[(-1.5, -9.), (-1.5, 2.), (-8.5, 2.)]);
            d.line(1.5, -3.5, 8.5, -3.5);
            d.line(5., -7., 5., 0.);
            d.hull(9., 4.5, 4.5)
        }
        Icon::Split => {
            d.frame(-9., -8., 18., 16.);
            d.line(0., -8., 0., 8.)
        }
        // A fleet: every ship gets the same order.
        Icon::Grid => {
            for (x, y) in [(0., -4.5), (-5.5, 5.5), (5.5, 5.5)] {
                d.solid(&[(x + 0.5, y - 5.), (x + 0.5, y + 0.8), (x - 3.2, y + 0.8)]);
                d.line(x - 3.8, y + 3., x + 3.8, y + 3.)
            }
        }
        // A submarine.
        Icon::Tunnel => {
            d.path(&[(0.5, -9.), (-1.5, -9.), (-1.5, -2.5)]);
            d.path(&[(-4., -2.5), (-3.5, -5.5), (1.5, -5.5), (2., -2.5)]);
            d.arc(-4.5, 2.5, 5., 90., 270.);
            d.path(&[(-4.5, -2.5), (4., -2.5), (9., 0.), (9., 5.), (4., 7.5)]);
            d.line(-4.5, 7.5, 4., 7.5);
            for x in [-4.5, 0., 4.5] {
                d.dot(x, 2.5, 1.2)
            }
        }
        // The dividers that measure distance on a chart.
        Icon::Tools => {
            d.ring(0., -6.5, 2.3);
            d.path(&[(-1.2, -4.5), (-6., 9.)]);
            d.path(&[(1.2, -4.5), (6., 9.)]);
            d.arc(0., -6.5, 10., 62., 118.)
        }
        // A treasure chest.
        Icon::Vault => {
            d.path(&[(-9., -1.), (-9., 8.), (9., 8.), (9., -1.)]);
            d.path(&[
                (-9., -1.),
                (-9., -4.),
                (-6., -7.5),
                (6., -7.5),
                (9., -4.),
                (9., -1.),
            ]);
            d.path(&[(-9., -1.), (-2.2, -1.)]);
            d.path(&[(2.2, -1.), (9., -1.)]);
            d.frame(-2.2, -3., 4.4, 5.5)
        }
        // The wheel of a ship.
        Icon::Settings => {
            d.ring(0., 0., 5.8);
            d.dot(0., 0., 1.9);
            for i in 0..8 {
                let (sin, cos) = (TAU * i as f32 / 8.).sin_cos();
                d.line(2. * cos, 2. * sin, 9.3 * cos, 9.3 * sin)
            }
        }
        Icon::Command => {
            d.path(&[(-7., -8.), (-1., -2.5), (-7., 3.)]);
            d.wave(-8.5, 8.5, 7.)
        }
        // A lifebuoy.
        Icon::Help => {
            d.ring(0., 0., 8.7);
            d.ring(0., 0., 3.8);
            for i in 0..4 {
                let (sin, cos) = (TAU * (i as f32 + 0.5) / 4.).sin_cos();
                for turn in [-1.4_f32, 1.4] {
                    let (x, y) = (-sin * turn, cos * turn);
                    d.line(4. * cos + x, 4. * sin + y, 8.4 * cos + x, 8.4 * sin + y)
                }
            }
        }
        // Cargo that comes on board.
        Icon::Import => {
            d.line(0., -9., 0., 0.5);
            d.path(&[(-3.5, -3.), (0., 0.5), (3.5, -3.)]);
            d.path(&[(-4., 3.5), (-9.5, 3.5), (-6., 8.5), (6., 8.5), (9.5, 3.5)]);
            d.line(9.5, 3.5, 4., 3.5)
        }
        // A string of signal flags.
        Icon::List => {
            d.line(-8.5, -9., -8.5, 9.);
            for y in [-6.5, 0., 6.5] {
                d.solid(&[(-8.5, y - 2.4), (-3.8, y), (-8.5, y + 2.4)]);
                d.line(-1., y, 8.5, y)
            }
        }
        Icon::Side => {
            d.frame(-8., -7., 16., 14.);
            d.line(-3., -7., -3., 7.)
        }
        // A lighthouse.
        Icon::Home => {
            d.path(&[(-3.5, -5.), (0., -8.5), (3.5, -5.)]);
            d.line(-4., -5., 4., -5.);
            d.path(&[(-2.5, -5.), (-4., 7.5)]);
            d.path(&[(2.5, -5.), (4., 7.5)]);
            d.line(-3.1, 0., 3.1, 0.);
            d.line(-7., 7.5, 7., 7.5);
            for x in [-1., 1.] {
                d.line(6. * x, -5.5, 9. * x, -7.);
                d.line(6. * x, -3., 9. * x, -1.5)
            }
        }
        Icon::Plus => {
            d.line(-5., 0., 5., 0.);
            d.line(0., -5., 0., 5.)
        }
        Icon::Down => d.path(&[(-4., -2.), (0., 2.5), (4., -2.)]),
        Icon::Folder => d.shape(&[
            (-8., -5.5),
            (-2.5, -5.5),
            (-0.5, -3.),
            (8., -3.),
            (8., 6.5),
            (-8., 6.5),
        ]),
        // A porthole with its bolts.
        Icon::Macro => {
            d.ring(0., 0., 8.7);
            d.dot(0., 0., 3.5);
            for i in 0..6 {
                let (sin, cos) = (TAU * i as f32 / 6.).sin_cos();
                d.dot(6.2 * cos, 6.2 * sin, 0.8)
            }
        }
        // A buoy marks the way into a port.
        Icon::Plug => {
            d.dot(0., -7.8, 1.8);
            d.line(0., -6., 0., -4.);
            d.path(&[(-5.5, 4.), (-2.5, -4.), (2.5, -4.), (5.5, 4.)]);
            d.line(-4., 0., 4., 0.);
            d.wave(-9., 9., 7.)
        }
        // A spyglass.
        Icon::Search => {
            d.shape(&[(-9., 1.), (-7.5, 5.), (-1., 2.5), (-2.5, -1.5)]);
            d.shape(&[(-2.5, -2.5), (-0.7, 3.), (8.8, -1.), (6.3, -7.8)]);
            d.path(&[(-3., 9.), (0., 2.8), (3.5, 9.)])
        }
        // Sonar.
        Icon::Pulse => {
            d.dot(-6.5, 6.5, 2.);
            for r in [5.5, 10., 14.5] {
                d.arc(-6.5, 6.5, r, -88., -2.)
            }
        }
        Icon::Key => {
            d.ring(-5., 0., 4.);
            d.dot(-5., 0., 1.2);
            d.line(-1., 0., 9., 0.);
            d.line(8., 0., 8., 4.);
            d.line(4.8, 0., 4.8, 3.)
        }
        // The bell that wakes the crew.
        Icon::Power => {
            d.ring(0., -7.8, 1.4);
            d.path(&[
                (-7.5, 5.),
                (-5., 2.),
                (-4.3, -3.),
                (-2.5, -5.8),
                (2.5, -5.8),
                (4.3, -3.),
                (5., 2.),
                (7.5, 5.),
            ]);
            d.line(-7.5, 5., 7.5, 5.);
            d.dot(0., 7.8, 1.7)
        }
        // A signal flag with a code.
        Icon::Dots => {
            d.line(-9., -7.5, -9., 9.);
            d.path(&[(-9., -6.5), (9., -6.5), (6., -1.5), (9., 3.5), (-9., 3.5)]);
            for x in [-5., -1., 3.] {
                d.dot(x, -1.5, 1.3)
            }
        }
        // A container ship.
        Icon::Server => {
            d.frame(-6.5, -3.5, 6., 5.);
            d.frame(-0.5, -3.5, 6., 5.);
            d.frame(-3.5, -8.5, 6., 5.);
            d.hull(9.5, 3.5, 5.)
        }
        // The crew, with a cap.
        Icon::People => {
            d.path(&[(-7.5, -5.), (-7., -8.), (0., -8.), (0.5, -5.)]);
            d.line(-8., -5., 1., -5.);
            d.arc(-3.5, -4.5, 3.2, 0., 180.);
            d.path(&[(-9.5, 8.), (-8.5, 3.), (-5.5, 1.3), (-1.5, 1.3), (1.5, 3.)]);
            d.line(1.5, 3., 2.5, 8.);
            d.path(&[(3., -6.5), (5.5, -6.), (6., -3.5), (4., -1.5)]);
            d.path(&[(5., 1.), (8., 2.5), (9.3, 8.)])
        }
        Icon::Plugin => d.cargo(),
        // A compass.
        Icon::Spark => {
            d.ring(0., 0., 8.7);
            d.solid(&[(0., -6.5), (1.9, 0.), (-1.9, 0.)]);
            d.path(&[(-1.9, 0.), (0., 6.5), (1.9, 0.)]);
            d.line(-6.3, 0., -4.6, 0.);
            d.line(6.3, 0., 4.6, 0.)
        }
        // A sandglass measured the watches on board.
        Icon::Clock => {
            d.line(-6.5, -8.5, 6.5, -8.5);
            d.line(-6.5, 8.5, 6.5, 8.5);
            d.path(&[(-5., -8.5), (-5., -5.), (-0.8, 0.), (-5., 5.), (-5., 8.5)]);
            d.path(&[(5., -8.5), (5., -5.), (0.8, 0.), (5., 5.), (5., 8.5)]);
            d.solid(&[(-3.5, 7.), (0., 3.5), (3.5, 7.)])
        }
        // A pennant that says go.
        Icon::Play => {
            d.line(-5.5, -8.5, -5.5, 9.);
            d.shape(&[(-5.5, -7.5), (7.5, -2.5), (-5.5, 2.5)])
        }
    }
}

/// The colors of the types of session, from the sea, the harbor lights and the buoys.
fn paint(kind: Kind, dark: bool) -> Color32 {
    use Kind::*;
    let rgb = Color32::from_rgb;
    let (day, night) = match kind {
        Ssh | Sftp | Serial => (rgb(0, 132, 126), rgb(86, 218, 207)),
        Rdp | Wsl | Browser => (rgb(16, 111, 200), rgb(103, 182, 255)),
        Rsh | File | AwsS3 => (rgb(211, 128, 9), rgb(255, 195, 96)),
        Xdmcp | Vnc => (rgb(121, 69, 177), rgb(192, 148, 255)),
        Ftp | Mosh => (rgb(70, 133, 39), rgb(157, 219, 119)),
        Telnet => (rgb(197, 75, 47), rgb(255, 150, 128)),
        Plugin => (rgb(176, 42, 118), rgb(255, 140, 200)),
        _ => (rgb(25, 35, 52), rgb(220, 232, 248)),
    };
    if dark {
        night
    } else {
        day
    }
}
/// The colored icon of a type of session, in a 22 point box.
pub fn kind(p: &Painter, c: Pos2, kind: Kind, dark: bool) {
    use Kind::*;
    let color = paint(kind, dark);
    let s = Stroke::new(1.7_f32, color);
    let d = Pen { p, c, s };
    match kind {
        // An anchor: moored safely.
        Ssh => {
            let d = Pen {
                s: Stroke::new(2.1_f32, color),
                ..d
            };
            d.ring(0., -7.5, 2.4);
            d.line(0., -5., 0., 9.5);
            d.line(-5., -2., 5., -2.);
            d.arc(0., 0.5, 9., 15., 165.);
            d.path(&[(-10.3, 5.5), (-8.8, 2.), (-5.7, 4.2)]);
            d.path(&[(10.3, 5.5), (8.8, 2.), (5.7, 4.2)])
        }
        // The sign of Signalmast: a prompt above the water.
        Local => {
            d.frame(-10.5, -9., 21., 18.);
            d.path(&[(-6., -5.), (-2., -1.5), (-6., 2.)]);
            d.wave(-6.5, 6.5, 5.)
        }
        // Signal flags, which everybody can read.
        Telnet | Rsh => {
            d.line(-10., -9.5, -10., 10.5);
            d.path(&[
                (-10., -8.5),
                (10.5, -8.5),
                (7., -1.5),
                (10.5, 5.5),
                (-10., 5.5),
            ]);
            if kind == Rsh {
                for (x, y, a, b) in [
                    (-3., -5., -4., 2.),
                    (1.5, -5., 0.5, 2.),
                    (-5.5, -2.7, 3., -2.7),
                    (-6., -0.3, 2.5, -0.3),
                ] {
                    d.line(x, y, a, b)
                }
            } else {
                d.path(&[(-6., -4.5), (-3., -1.5), (-6., 1.5)]);
                d.line(-1., 2., 4., 2.)
            }
        }
        // A screen as the sail of a ship.
        Xdmcp | Rdp | Vnc => {
            d.frame(-10., -10.5, 20., 14.);
            d.hull(8.5, 6.5, 4.);
            match kind {
                Xdmcp => {
                    d.line(-3.5, -7., 3.5, 0.);
                    d.line(-3.5, 0., 3.5, -7.)
                }
                Rdp => {
                    d.block(-6.5, -7.5, 6., 4.5);
                    d.frame(-1.5, -4.7, 7.5, 5.)
                }
                _ => d.path(&[(-4.5, -7.), (0., 0.), (4.5, -7.)]),
            }
        }
        Ftp | Sftp => {
            d.line(-5., 4., -5., -9.);
            d.path(&[(-9., -5.), (-5., -9.), (-1., -5.)]);
            d.line(5., -9., 5., 4.);
            d.path(&[(1., 0.), (5., 4.), (9., 0.)]);
            // The safe way over the water.
            if kind == Sftp {
                d.wave(-10., 10., 8.5)
            }
        }
        Serial => {
            d.shape(&[(-11., -8.), (11., -8.), (8., 4.), (-8., 4.)]);
            for i in 0..4 {
                d.dot(i as f32 * 4. - 6., -4.2, 1.1)
            }
            for i in 0..3 {
                d.dot(i as f32 * 4. - 4., 0.2, 1.1)
            }
            d.line(-4., 4., -4., 10.);
            d.line(4., 4., 4., 10.)
        }
        File => {
            d.block(-11., -8., 10., 6.);
            d.block(-11., -5., 22., 14.);
            let edge = Stroke::new(1.5_f32, Color32::from_rgb(25, 35, 52));
            p.line_segment([c + vec2(-9., -2.), c + vec2(9., -2.)], edge);
        }
        // The globe of a navigator, on its stand.
        Browser => {
            d.ring(0., -1.5, 8.);
            d.line(-8., -1.5, 8., -1.5);
            let oval =
                eframe::egui::epaint::EllipseShape::stroke(c + vec2(0., -1.5), vec2(3.4, 8.), s);
            p.add(oval);
            d.arc(0., -1.5, 11., 35., 145.);
            d.line(-4.5, 10.5, 4.5, 10.5)
        }
        // A sailboat keeps going in rough water.
        Mosh => {
            d.solid(&[(1., -10.), (9., 3.), (1., 3.)]);
            d.shape(&[(-1.8, -6.5), (-1.8, 3.), (-8., 3.)]);
            d.wave(-10., 10., 7.5)
        }
        // A bucket.
        AwsS3 => {
            d.arc(0., -3., 7., 180., 360.);
            d.shape(&[(-9.5, -3.), (9.5, -3.), (6.5, 10.), (-6.5, 10.)]);
            d.solid(&[(-8.5, 1.), (8.5, 1.), (6.5, 10.), (-6.5, 10.)])
        }
        Plugin => d.cargo(),
        // Four fields, like a signal flag.
        Wsl => {
            d.block(-10., -10., 9., 9.);
            d.block(1., 1., 9., 9.);
            d.frame(1.8, -9.2, 7.4, 7.4);
            d.frame(-9.2, 1.8, 7.4, 7.4)
        }
        // Through the water to the other side.
        LocalForward | RemoteForward | DynamicForward => {
            let way = if kind == RemoteForward { -1. } else { 1. };
            let arrow = |way: f32, y: f32| {
                d.line(-9.5 * way, y, 9.5 * way, y);
                d.path(&[(5.5 * way, y - 4.), (9.5 * way, y), (5.5 * way, y + 4.)])
            };
            if kind == DynamicForward {
                arrow(1., -5.);
                arrow(-1., 5.)
            } else {
                arrow(way, -3.);
                d.wave(-10., 10., 6.)
            }
        }
    }
}
