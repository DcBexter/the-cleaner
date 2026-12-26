//! Language, numbers and dates, the way the person reads them.

use cleaner_core::background::{Advice, Item, Kind};
use cleaner_core::finding::WayBack;
use cleaner_core::journal::Run;
use cleaner_core::text::Text;
use jiff::{Timestamp, ZonedDateTime, civil::Date, tz::TimeZone};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static GERMAN: AtomicBool = AtomicBool::new(true);

/// `"de"`, `"en"`, or empty for the language of the system.
pub fn set_language(wanted: &str) {
    let german = match wanted {
        "de" => true,
        "en" => false,
        _ => sys_locale::get_locale().is_some_and(|name| name.starts_with("de")),
    };
    // The tests run side by side and all expect German.
    let german = german || cfg!(test);
    GERMAN.store(german, Relaxed);
    // the view of the disk space comes from outside and has its own texts
    rust_bausteine::space::text::set_german(german);
}

pub fn german() -> bool {
    GERMAN.load(Relaxed)
}

/// One of two fixed texts. For texts from the core there is [`get`].
pub fn t<'a>(de: &'a str, en: &'a str) -> &'a str {
    if german() { de } else { en }
}

pub fn get(text: &Text) -> &str {
    text.get(german())
}

/// 1234567 → 1.234.567
pub fn number(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push_str(t(".", ","));
        }
        out.push(digit);
    }
    out
}

/// "1 Fund", "12 Funde"
pub fn many(n: u64, one: &str, more: &str) -> String {
    format!("{} {}", number(n), if n == 1 { one } else { more })
}

pub fn bytes(n: u64) -> String {
    let mut value = n as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        // 1023.96 would be shown as 1024.0
        if value < 1023.95 {
            return match unit {
                "B" => format!("{n} B"),
                // nobody needs the tenth of a kilobyte
                "KB" => format!("{} KB", value.round().max(1.0)),
                _ => format!("{} {unit}", decimal(value)),
            };
        }
        value /= 1024.0;
    }
    format!("{} TB", decimal(value))
}

fn decimal(value: f64) -> String {
    let text = format!("{value:.1}");
    if german() { text.replace('.', ",") } else { text }
}

/// What the button does: "4,2 GB aufräumen", or without a size when there is none worth naming.
pub fn clean_up(size: u64) -> String {
    match (size, german()) {
        (0, _) => t("Aufräumen", "Clean up").to_owned(),
        (_, true) => format!("{} aufräumen", bytes(size)),
        (_, false) => format!("Clean up {}", bytes(size)),
    }
}

/// For something whose name nobody knows any more. An ID says nothing to anybody.
pub fn a_change() -> String {
    t("Eine Änderung", "A change").to_owned()
}

/// "1 Änderung", "7 Änderungen"
pub fn changes(count: u64) -> String {
    many(count, t("Änderung", "change"), t("Änderungen", "changes"))
}

/// What can still be brought back of a run, in the window as in the terminal.
pub fn back(run: &Run) -> String {
    if run.undoable > 0 {
        return format!("{} {}", changes(run.undoable as u64), t("zurückholbar", "can be undone"));
    }
    if run.undone {
        return t("Zurückgeholt", "Undone").to_owned();
    }
    let done = || run.entries.iter().filter(|entry| entry.count > 0);
    let some_in_bin = done().any(|entry| entry.back == WayBack::Bin || entry.in_bin > 0);
    let some_gone = done().any(|entry| match entry.back {
        WayBack::History => false,
        WayBack::Bin => entry.in_bin < entry.bytes,
        WayBack::None => true,
    });
    match (some_in_bin, some_gone) {
        (true, true) => t("Teils im Papierkorb", "Partly in the recycle bin"),
        (true, false) => t("Im Papierkorb", "In the recycle bin"),
        _ => t("Endgültig gelöscht", "Deleted for good"),
    }
    .to_owned()
}

/// How large a finding is. Entries in a database or the registry have no size worth naming, so they are counted.
pub fn amount(size: u64, count: u64) -> String {
    if size == 0 && count > 0 { many(count, t("Eintrag", "entry"), t("Einträge", "entries")) } else { bytes(size) }
}

/// 3 h 12 min, 4 min 5 s, 0,3 s
pub fn duration(time: std::time::Duration) -> String {
    let seconds = time.as_secs();
    match seconds {
        0 if time.is_zero() => "0 s".to_owned(),
        0..10 => format!("{} s", decimal(time.as_secs_f64())),
        10..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", number(seconds / 3600), seconds % 3600 / 60),
    }
}

/// How dates are shown: against which moment and in which time zone.
pub struct Clock {
    now: i64,
    zone: TimeZone,
}

impl Clock {
    pub fn system() -> Self {
        Self { now: cleaner_core::journal::now(), zone: TimeZone::system() }
    }

    /// The fixed moment of the sample data, so pictures always look the same.
    pub fn demo() -> Self {
        Self { now: cleaner_core::demo::NOW, zone: TimeZone::UTC }
    }

    /// "1. Dezember 2026"
    pub fn day(&self, time: i64) -> String {
        self.local(time).map(|time| written(time.date())).unwrap_or_default()
    }

    fn local(&self, time: i64) -> Option<ZonedDateTime> {
        Some(Timestamp::from_second(time).ok()?.to_zoned_datetime(self.zone.clone()))
    }

    /// "Heute, 10:00", "Gestern, 18:12", "17. November 2026, 10:00"
    pub fn moment(&self, time: i64) -> String {
        let (Some(then), Some(now)) = (self.local(time), self.local(self.now)) else { return String::new() };
        let day = if then.date() == now.date() {
            t("Heute", "Today").to_owned()
        } else if now.date().yesterday().is_ok_and(|day| day == then.date()) {
            t("Gestern", "Yesterday").to_owned()
        } else {
            written(then.date())
        };
        format!("{day}, {:02}:{:02}", then.hour(), then.minute())
    }
}

fn written(date: Date) -> String {
    const DE: &str = "Januar Februar März April Mai Juni Juli August September Oktober November Dezember";
    const EN: &str = "January February March April May June July August September October November December";
    let month = t(DE, EN).split(' ').nth(date.month() as usize - 1).unwrap_or_default();
    format!("{}{} {month} {}", date.day(), t(".", ""), date.year())
}

/// What we think of an entry of the background. The same words everywhere, otherwise one advice looks like two.
pub fn advice(item: &Item) -> &'static str {
    match item.advice {
        _ if item.kind == Kind::Process => t("Nur zur Ansicht", "Only to look at"),
        Advice::Keep => t("Behalten", "Keep"),
        Advice::Off => t("Besser aus", "Better off"),
        Advice::Optional => t("Kann aus", "Can be off"),
        Advice::Unknown => t("Unbekannt", "Unknown"),
    }
}

/// Starts by itself, and it could do without.
pub fn worth_a_look(item: &Item) -> bool {
    let can_switch = item.locked.is_none() && item.kind != Kind::Process;
    item.on && can_switch && matches!(item.advice, Advice::Off | Advice::Optional)
}

/// The version of the winapp2 list is its date: 261121 → 21. November 2026
pub fn list_date(version: u64) -> String {
    let (year, month, day) = (2000 + version / 10_000, version / 100 % 100, version % 100);
    Date::new(year as i16, month as i8, day as i8).map_or_else(|_| version.to_string(), written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn numbers_read_like_german() {
        assert_eq!(number(1_234_567), "1.234.567");
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(700), "700 B");
        assert_eq!(bytes(1536), "2 KB");
        assert_eq!(bytes(6_500_000_000), "6,1 GB");
        assert_eq!(bytes(1024 * 1024 - 1), "1,0 MB");
        assert_eq!(amount(0, 1), "1 Eintrag");
        assert_eq!(amount(0, 18_430), "18.430 Einträge");
    }

    #[test]
    fn times_and_dates() {
        assert_eq!(duration(Duration::from_millis(340)), "0,3 s");
        assert_eq!(duration(Duration::from_secs(245)), "4 min 5 s");
        assert_eq!(duration(Duration::from_secs(11_520)), "3 h 12 min");
        let clock = Clock::demo();
        assert_eq!(clock.moment(cleaner_core::demo::NOW), "Heute, 10:00");
        assert_eq!(clock.moment(cleaner_core::demo::NOW - 86_400), "Gestern, 10:00");
        assert_eq!(clock.moment(cleaner_core::demo::NOW - 14 * 86_400), "17. November 2026, 10:00");
        assert_eq!(list_date(261_121), "21. November 2026");
        assert_eq!(list_date(999_999), "999999");
    }
}
