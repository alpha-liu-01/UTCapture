// SPDX-License-Identifier: GPL-3.0-or-later
//! Keeps the screen on while streaming: a screen that is off captures as black. Lomiri's
//! `com.canonical.Unity.Screen.keepDisplayOn` also turns the screen on if it is off.

use gio::glib;
use gio::prelude::*;

const NAME: &str = "com.canonical.Unity.Screen";
const PATH: &str = "/com/canonical/Unity/Screen";

pub struct DisplayKeeper {
    bus: Option<gio::DBusConnection>,
    cookie: Option<i32>,
}

impl DisplayKeeper {
    pub fn new() -> DisplayKeeper {
        let mut k = DisplayKeeper { bus: None, cookie: None };
        match gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
            Ok(bus) => {
                match bus.call_sync(
                    Some(NAME),
                    PATH,
                    NAME,
                    "keepDisplayOn",
                    None,
                    Some(glib::VariantTy::new("(i)").unwrap()),
                    gio::DBusCallFlags::NONE,
                    2000,
                    gio::Cancellable::NONE,
                ) {
                    Ok(v) => {
                        let cookie = v.get::<(i32,)>().map(|t| t.0);
                        crate::log!("keeping the screen on (request {})", cookie.unwrap_or(-1));
                        k.cookie = cookie;
                    }
                    Err(e) => crate::log!("cannot keep the screen on: {e}"),
                }
                k.bus = Some(bus);
            }
            Err(e) => crate::log!("cannot keep the screen on (no system bus): {e}"),
        }
        k
    }

    pub fn release(&mut self) {
        if let (Some(bus), Some(cookie)) = (&self.bus, self.cookie.take()) {
            let _ = bus.call_sync(
                Some(NAME),
                PATH,
                NAME,
                "removeDisplayOnRequest",
                Some(&(cookie,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            );
        }
    }
}

/// Whether any backlight is on (None if unknown).
pub fn backlight_on() -> Option<bool> {
    let dir = std::fs::read_dir("/sys/class/backlight").ok()?;
    let mut any = false;
    for e in dir.flatten() {
        let v = std::fs::read_to_string(e.path().join("brightness")).ok()?;
        any |= v.trim().parse::<u64>().unwrap_or(0) > 0;
    }
    Some(any)
}
