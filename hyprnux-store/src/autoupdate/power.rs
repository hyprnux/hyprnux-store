//! Whether the computer runs on its battery: UPower's `OnBattery`, read
//! once on the system bus through the bus seam, read only. No UPower, no
//! answer or an answer that is not a boolean is [`Power::Unknown`], which
//! the automatic updates treat as the battery: nothing installs.

use std::time::Duration;

use zbus::zvariant::OwnedValue;

use crate::bus::Bus;

const SERVICE: &str = "org.freedesktop.UPower";
const PATH: &str = "/org/freedesktop/UPower";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Mains,
    Battery,
    Unknown,
}

impl Power {
    pub fn word(self) -> &'static str {
        match self {
            Self::Mains => "mains",
            Self::Battery => "battery",
            Self::Unknown => "unknown",
        }
    }
}

/// UPower's `OnBattery`, once.
pub fn read_once(bus: &Bus) -> Power {
    futures_lite::future::block_on(async {
        let Some(Ok(conn)) = bus.connect_bounded(CALL_TIMEOUT).await else {
            return Power::Unknown;
        };
        let Ok(reply) = conn
            .call_method(
                Some(SERVICE),
                PATH,
                Some(PROPERTIES),
                "Get",
                &(SERVICE, "OnBattery"),
            )
            .await
        else {
            return Power::Unknown;
        };
        let Ok(value) = reply.body().deserialize::<OwnedValue>() else {
            return Power::Unknown;
        };
        match bool::try_from(value) {
            Ok(true) => Power::Battery,
            Ok(false) => Power::Mains,
            Err(_) => Power::Unknown,
        }
    })
}

#[cfg(test)]
pub(crate) mod fake {
    //! UPower on a private test bus, answering `OnBattery` with a fixed
    //! value.

    use crate::bus::test_bus::TestBus;
    use crate::bus::Bus;

    struct UPower {
        on_battery: bool,
    }

    #[zbus::interface(name = "org.freedesktop.UPower")]
    impl UPower {
        #[zbus(property)]
        fn on_battery(&self) -> bool {
            self.on_battery
        }
    }

    pub struct FakeUPower {
        _conn: zbus::Connection,
    }

    impl FakeUPower {
        pub fn serve(bus: &TestBus, on_battery: bool) -> Self {
            let Bus::Address(address) = bus.bus() else {
                unreachable!("a test bus has an address")
            };
            let conn = futures_lite::future::block_on(async {
                zbus::connection::Builder::address(address.as_str())?
                    .serve_at("/org/freedesktop/UPower", UPower { on_battery })?
                    .name("org.freedesktop.UPower")?
                    .build()
                    .await
            })
            .expect("the fake UPower starts");
            Self { _conn: conn }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeUPower;
    use super::*;
    use crate::bus::test_bus::TestBus;

    #[test]
    fn upower_says_battery_or_mains() {
        for (on_battery, power) in [(true, Power::Battery), (false, Power::Mains)] {
            let bus = TestBus::start("autoupdate-power");
            let _upower = FakeUPower::serve(&bus, on_battery);
            assert_eq!(read_once(&bus.bus()), power);
        }
    }

    #[test]
    fn no_upower_or_the_refusing_seam_is_unknown() {
        let bus = TestBus::start("autoupdate-power-none");
        assert_eq!(read_once(&bus.bus()), Power::Unknown);
        assert_eq!(read_once(&Bus::Refuse), Power::Unknown);
    }
}
