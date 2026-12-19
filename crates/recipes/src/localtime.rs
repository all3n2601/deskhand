//! Times of day for schedules: `at = "09:00"` on some days of the week, in the machine's local time.
//!
//! The arithmetic is pure and takes the zone's offset as a function, so it is tested with fixed and with
//! daylight-saving offsets. The only platform code is [`local_offset_secs`].
use std::fmt;

/// A time of day (24 hour, local) on some days of the week.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct At {
    /// Hours times 60 plus minutes.
    pub minute_of_day: u32,
    /// Bit 0 is Monday, bit 6 is Sunday.
    pub days: u8,
}

const ALL_DAYS: u8 = 0x7f;
const NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

impl At {
    /// `time` is `HH:MM` (00:00 to 23:59); `days` are `mon`..`sun`, or none for every day.
    pub fn parse(time: &str, days: Option<&[String]>) -> Result<At, String> {
        let t = time.trim();
        let (h, m) = t.split_once(':').ok_or_else(|| format!("{t:?} is not a time: write 24 hour HH:MM, like 09:30"))?;
        let ok = |s: &str| (s.len() == 2) && s.bytes().all(|b| b.is_ascii_digit());
        if !ok(h) || !ok(m) {
            return Err(format!("{t:?} is not a time: write 24 hour HH:MM, like 09:30"));
        }
        let (h, m): (u32, u32) = (h.parse().unwrap_or(99), m.parse().unwrap_or(99));
        if h > 23 || m > 59 {
            return Err(format!("{t:?} is not a time: hours are 00 to 23 and minutes 00 to 59"));
        }
        let mut mask = 0u8;
        match days {
            None => mask = ALL_DAYS,
            Some([]) => return Err("days is empty: name at least one of mon, tue, wed, thu, fri, sat, sun".into()),
            Some(list) => {
                for d in list {
                    let i = NAMES.iter().position(|n| *n == d.trim().to_lowercase()).ok_or_else(|| "days are mon, tue, wed, thu, fri, sat and sun".to_string())?;
                    mask |= 1 << i;
                }
            }
        }
        Ok(At { minute_of_day: h * 60 + m, days: mask })
    }

    fn on(&self, day_since_epoch: i64) -> bool {
        // 1970-01-01 was a Thursday
        let weekday = (day_since_epoch + 3).rem_euclid(7);
        self.days & (1 << weekday) != 0
    }

    /// The first moment (Unix seconds) after `after` that is this time of day on an allowed day in the local zone.
    /// `offset(t)` is the zone's offset from UTC in seconds at Unix time `t`. At a clock change the time is the
    /// one the clocks show; a time that does not exist that day (skipped by the change) happens an hour later.
    pub fn next_after(&self, after: i64, offset: &dyn Fn(i64) -> Option<i64>) -> Option<i64> {
        let off0 = offset(after)?;
        let first_day = (after + off0).div_euclid(86_400);
        for k in 0..=8 {
            let day = first_day + k;
            if !self.on(day) {
                continue;
            }
            let local = day * 86_400 + i64::from(self.minute_of_day) * 60;
            let o1 = offset(local - off0)?;
            let mut at = local - o1;
            let o2 = offset(at)?;
            if o2 != o1 {
                at = local - o2;
            }
            if at > after {
                return Some(at);
            }
        }
        None
    }

    /// Next time by the machine's own clock and zone.
    pub fn next_local(&self, after: i64) -> Option<i64> {
        self.next_after(after, &local_offset_secs)
    }
}

impl fmt::Display for At {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.minute_of_day / 60, self.minute_of_day % 60)?;
        if self.days != ALL_DAYS {
            let names: Vec<&str> = NAMES.iter().enumerate().filter(|(i, _)| self.days & (1 << i) != 0).map(|(_, n)| *n).collect();
            write!(f, " on {}", names.join(","))?;
        }
        Ok(())
    }
}

/// Whether this build can read the local zone (`at` schedules need it).
pub const fn local_time_supported() -> bool {
    cfg!(unix)
}

/// The local zone's offset from UTC in seconds at Unix time `t`, daylight saving included.
#[cfg(unix)]
pub fn local_offset_secs(t: i64) -> Option<i64> {
    let t = t as libc::time_t;
    // SAFETY: `localtime_r` writes only into the `tm` we pass, and reads `t`.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    if r.is_null() {
        None
    } else {
        // `tm_gmtoff` is an i32 on some systems and an i64 on others
        #[allow(clippy::useless_conversion)]
        Some(i64::from(tm.tm_gmtoff))
    }
}

#[cfg(not(unix))]
pub fn local_offset_secs(_t: i64) -> Option<i64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3600;
    fn fixed(secs: i64) -> impl Fn(i64) -> Option<i64> {
        move |_| Some(secs)
    }
    // 2026-12-21 is a Monday: 20808 days since the epoch
    const MON: i64 = 20_808 * 86_400;

    #[test]
    fn parses_times_and_days() {
        assert_eq!(At::parse("09:30", None).unwrap(), At { minute_of_day: 570, days: 0x7f });
        assert_eq!(At::parse("00:00", Some(&["sat".into(), "SUN".into()])).unwrap().days, 0b110_0000);
        for bad in ["9:30", "24:00", "09:60", "0930", "09:3", "ab:cd", "", "09:30:00", "-1:00", "+9:00"] {
            assert!(At::parse(bad, None).is_err(), "{bad}");
        }
        assert!(At::parse("09:00", Some(&[])).is_err());
        assert!(At::parse("09:00", Some(&["monday".into()])).is_err());
    }

    #[test]
    fn the_next_time_is_after_now_and_never_now() {
        let a = At::parse("09:00", None).unwrap();
        // Monday 08:00 UTC -> Monday 09:00; at exactly 09:00 -> Tuesday 09:00
        assert_eq!(a.next_after(MON + 8 * H, &fixed(0)), Some(MON + 9 * H));
        assert_eq!(a.next_after(MON + 9 * H, &fixed(0)), Some(MON + 86_400 + 9 * H));
        assert_eq!(a.next_after(MON + 9 * H + 1, &fixed(0)), Some(MON + 86_400 + 9 * H));
    }

    #[test]
    fn it_uses_the_local_day_and_zone() {
        let a = At::parse("09:00", None).unwrap();
        // UTC-5: 09:00 local is 14:00 UTC. At Monday 13:00 UTC it is 08:00 local.
        assert_eq!(a.next_after(MON + 13 * H, &fixed(-5 * H)), Some(MON + 14 * H));
        // At Monday 02:00 UTC it is still Sunday 21:00 local: the next 09:00 is Monday 09:00 local
        assert_eq!(a.next_after(MON + 2 * H, &fixed(-5 * H)), Some(MON + 14 * H));
    }

    #[test]
    fn it_skips_days_not_named() {
        let fri = At::parse("17:00", Some(&["fri".into()])).unwrap();
        assert_eq!(fri.next_after(MON + 8 * H, &fixed(0)), Some(MON + 4 * 86_400 + 17 * H));
        // Friday 17:00 itself has passed: a week later
        assert_eq!(fri.next_after(MON + 4 * 86_400 + 17 * H, &fixed(0)), Some(MON + 11 * 86_400 + 17 * H));
        let weekdays = At::parse("09:00", Some(&["mon".into(), "tue".into(), "wed".into(), "thu".into(), "fri".into()])).unwrap();
        // Friday after 09:00 -> Monday
        assert_eq!(weekdays.next_after(MON + 4 * 86_400 + 10 * H, &fixed(0)), Some(MON + 7 * 86_400 + 9 * H));
    }

    #[test]
    fn a_clock_change_keeps_the_time_on_the_clock() {
        // a zone that is UTC-5 until the instant `change` and UTC-4 after it (spring forward at Monday 07:00 UTC)
        let change = MON + 7 * H;
        let zone = move |t: i64| Some(if t < change { -5 * H } else { -4 * H });
        let a = At::parse("09:00", None).unwrap();
        // from Sunday: 09:00 local on Monday is after the change, so 13:00 UTC, not 14:00
        assert_eq!(a.next_after(MON - 86_400 + 15 * H, &zone), Some(MON + 13 * H));
        // the day before the change it was 14:00 UTC
        assert_eq!(a.next_after(MON - 86_400 + H, &zone), Some(MON - 86_400 + 14 * H));
    }

    #[test]
    fn it_gives_up_when_the_zone_cannot_be_read() {
        let a = At::parse("09:00", None).unwrap();
        assert_eq!(a.next_after(MON, &|_| None), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_machines_own_zone_agrees_with_itself() {
        let a = At::parse("09:00", None).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let next = a.next_local(now).unwrap();
        assert!(next > now && next <= now + 25 * H + 1);
        let off = local_offset_secs(next).unwrap();
        assert_eq!((next + off).rem_euclid(86_400), 9 * H);
    }

    #[test]
    fn displays_as_it_was_written() {
        assert_eq!(At::parse("07:05", None).unwrap().to_string(), "07:05");
        assert_eq!(At::parse("07:05", Some(&["tue".into(), "mon".into()])).unwrap().to_string(), "07:05 on mon,tue");
    }
}
