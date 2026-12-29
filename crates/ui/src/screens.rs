//! What the screens can show.

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output::{self, WlOutput}, wl_registry::{self, WlRegistry}};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

/// One screen as it's set now: its pixels the way round it's looked at, the pictures it shows in a second, and the points it has room for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Screen { pub size: (i32, i32), pub rate: i32, pub points: (i32, i32) }

#[derive(Default)]
struct Found { mode: (i32, i32, i32), turned: bool, scale: i32 }
struct All(Vec<(WlOutput, Found)>);
impl Dispatch<WlRegistry, GlobalListContents> for All { fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {} }
impl Dispatch<WlOutput, ()> for All {
    fn event(s: &mut Self, o: &WlOutput, e: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some((_, f)) = s.0.iter_mut().find(|x| x.0 == *o) else { return };
        use wl_output::Transform as T;
        match e {
            wl_output::Event::Mode { flags: WEnum::Value(m), width, height, refresh } if m.contains(wl_output::Mode::Current) => f.mode = (width, height, refresh),
            wl_output::Event::Geometry { transform: WEnum::Value(t), .. } => f.turned = matches!(t, T::_90 | T::_270 | T::Flipped90 | T::Flipped270),
            wl_output::Event::Scale { factor } => f.scale = factor,
            _ => {}
        }
    }
}
impl Found {
    fn screen(&self) -> Option<Screen> {
        let (w, h, rate) = self.mode;
        if w <= 0 || h <= 0 { return None; }
        let (size, k) = (if self.turned { (h, w) } else { (w, h) }, self.scale.max(1));
        // Rates come in thousandths, as 59.951 for what everybody calls 60.
        Some(Screen { size, rate: (rate + 500) / 1000, points: (size.0 / k, size.1 / k) })
    }
}

/// The screens there are now. Asks on a connection of its own, so it can be called from any thread, with or without a window.
pub fn screens() -> Vec<Screen> {
    let ask = || {
        let conn = Connection::connect_to_env().ok()?;
        let (globals, mut queue) = registry_queue_init::<All>(&conn).ok()?;
        let q = queue.handle();
        let of = |g: wayland_client::globals::Global| (g.interface == "wl_output").then(|| (globals.registry().bind::<WlOutput, _, _>(g.name, g.version.min(2), &q, ()), Found::default()));
        let mut all = All(globals.contents().clone_list().into_iter().filter_map(of).collect());
        queue.roundtrip(&mut all).ok()?;
        Some(all.0.iter().filter_map(|o| o.1.screen()).collect())
    };
    ask().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screens_as_people_call_them() {
        let f = Found { mode: (2560, 1440, 143_973), turned: false, scale: 2 };
        assert_eq!(f.screen(), Some(Screen { size: (2560, 1440), rate: 144, points: (1280, 720) }));
        assert_eq!(Found { turned: true, scale: 0, ..f }.screen(), Some(Screen { size: (1440, 2560), rate: 144, points: (1440, 2560) }));
        assert_eq!(Found::default().screen(), None);
    }
}
