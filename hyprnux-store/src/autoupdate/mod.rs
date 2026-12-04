//! Automatic updates: when the scheduled run happens, and what
//! it may do by itself.
//!
//! The schedule is four typed settings ([`schedule`]); `--apply-schedule`
//! ([`apply`]) turns them into the updates timer's drop-in under the user's
//! config folder ([`unit_dir`]) and tells the user's systemd
//! ([`systemd`]). The timer then starts `--check-updates` as before, and
//! `--auto-update` ([`install`], `net` builds): with `updates.mode =
//! install-apps`, the person's own Flatpak apps updated by themselves when
//! nothing holds them back (permissions, battery, end of life).

pub mod apply;
#[cfg(feature = "net")]
pub mod flatpak;
#[cfg(feature = "net")]
pub mod install;
#[cfg(feature = "net")]
pub mod power;
pub mod schedule;
pub mod systemd;
pub mod unit_dir;

#[cfg(test)]
mod units_tests;
