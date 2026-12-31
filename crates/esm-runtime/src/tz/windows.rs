//! The time zone of Windows, as `zoneinfo_windows.go` uses it: the rules of this year apply to all the years.
use super::{Location, PosixTz, Rule};

/// The zone of the system.
#[derive(Clone)]
pub(crate) struct LocalZone {
    pub location: Location,
    std_name: String,
    dst_name: String,
}

/// A `SYSTEMTIME` which says "the `week`th `weekday` of `month`"; the week 5 is the last one.
#[derive(Clone, Copy)]
pub(crate) struct Transition {
    pub month: u16,
    pub week: u16,
    pub weekday: u16,
    pub secs: i64,
}

/// A `TIME_ZONE_INFORMATION`. The biases are minutes west of UTC.
pub(crate) struct Info {
    pub bias: i32,
    pub std_bias: i32,
    pub dst_bias: i32,
    /// The English name of the standard time.
    pub key: String,
    /// The names in the language of the system.
    pub std_name: String,
    pub dst_name: String,
    /// When the standard and the daylight time start. `None` if there is no daylight time.
    pub changes: Option<(Transition, Transition)>,
}

impl LocalZone {
    pub fn new(info: &Info) -> Self {
        let offset = |extra: i32| -i64::from(info.bias + extra) * 60;
        let rule =
            |t: Transition| (Rule::MonthWeekDay(u32::from(t.month), u32::from(t.week), u32::from(t.weekday)), t.secs);
        let tz = match info.changes {
            // As in Go, the bias of the standard time counts only if there is a daylight time.
            None => PosixTz { std_offset: offset(0), dst: None },
            Some((std, dst)) => {
                PosixTz { std_offset: offset(info.std_bias), dst: Some((offset(info.dst_bias), rule(dst), rule(std))) }
            }
        };
        let (std_name, dst_name) = abbreviations(info);
        Self { location: Location { extend: Some(tz), ..Location::utc() }, std_name, dst_name }
    }

    /// The offset from UTC in seconds, the abbreviation of the zone, and whether it is daylight time.
    pub fn at(&self, unix_secs: i64) -> (i64, &str, bool) {
        let offset = self.location.offset(unix_secs);
        let is_dst = self.location.extend.as_ref().is_some_and(|tz| tz.dst.is_some() && offset != tz.std_offset);
        (offset, if is_dst { &self.dst_name } else { &self.std_name }, is_dst)
    }
}

/// `abbrev`. Go looks for the English name of the zone in the registry.
fn abbreviations(info: &Info) -> (String, String) {
    for name in [&info.std_name, &info.key] {
        if let Ok(i) = ABBREVIATIONS.binary_search_by_key(&name.as_str(), |(name, ..)| name) {
            let (_, std, dst) = ABBREVIATIONS[i];
            return (std.to_owned(), dst.to_owned());
        }
    }
    let capitals = |s: &str| s.chars().filter(char::is_ascii_uppercase).collect();
    (capitals(&info.std_name), capitals(&info.dst_name))
}

/// The zone of the system when the program started; `None` if it is unknown.
#[cfg(windows)]
pub(crate) fn local() -> Option<LocalZone> {
    static LOCAL: std::sync::LazyLock<Option<LocalZone>> =
        std::sync::LazyLock::new(|| crate::os::time_zone_info().as_ref().map(LocalZone::new));
    LOCAL.clone()
}

/// The names of the standard time with the abbreviations of the standard and the daylight time, from
/// `zoneinfo_abbrs_windows.go`.
static ABBREVIATIONS: [(&str, &str, &str); 139] = [
    ("AUS Central Standard Time", "ACST", "ACST"),
    ("AUS Eastern Standard Time", "AEST", "AEDT"),
    ("Afghanistan Standard Time", "+0430", "+0430"),
    ("Alaskan Standard Time", "AKST", "AKDT"),
    ("Aleutian Standard Time", "HST", "HDT"),
    ("Altai Standard Time", "+07", "+07"),
    ("Arab Standard Time", "+03", "+03"),
    ("Arabian Standard Time", "+04", "+04"),
    ("Arabic Standard Time", "+03", "+03"),
    ("Argentina Standard Time", "-03", "-03"),
    ("Astrakhan Standard Time", "+04", "+04"),
    ("Atlantic Standard Time", "AST", "ADT"),
    ("Aus Central W. Standard Time", "+0845", "+0845"),
    ("Azerbaijan Standard Time", "+04", "+04"),
    ("Azores Standard Time", "-01", "+00"),
    ("Bahia Standard Time", "-03", "-03"),
    ("Bangladesh Standard Time", "+06", "+06"),
    ("Belarus Standard Time", "+03", "+03"),
    ("Bougainville Standard Time", "+11", "+11"),
    ("Canada Central Standard Time", "CST", "CST"),
    ("Cape Verde Standard Time", "-01", "-01"),
    ("Caucasus Standard Time", "+04", "+04"),
    ("Cen. Australia Standard Time", "ACST", "ACDT"),
    ("Central America Standard Time", "CST", "CST"),
    ("Central Asia Standard Time", "+06", "+06"),
    ("Central Brazilian Standard Time", "-04", "-04"),
    ("Central Europe Standard Time", "CET", "CEST"),
    ("Central European Standard Time", "CET", "CEST"),
    ("Central Pacific Standard Time", "+11", "+11"),
    ("Central Standard Time", "CST", "CDT"),
    ("Central Standard Time (Mexico)", "CST", "CST"),
    ("Chatham Islands Standard Time", "+1245", "+1345"),
    ("China Standard Time", "CST", "CST"),
    ("Cuba Standard Time", "CST", "CDT"),
    ("Dateline Standard Time", "-12", "-12"),
    ("E. Africa Standard Time", "EAT", "EAT"),
    ("E. Australia Standard Time", "AEST", "AEST"),
    ("E. Europe Standard Time", "EET", "EEST"),
    ("E. South America Standard Time", "-03", "-03"),
    ("Easter Island Standard Time", "-06", "-05"),
    ("Eastern Standard Time", "EST", "EDT"),
    ("Eastern Standard Time (Mexico)", "EST", "EST"),
    ("Egypt Standard Time", "EET", "EEST"),
    ("Ekaterinburg Standard Time", "+05", "+05"),
    ("FLE Standard Time", "EET", "EEST"),
    ("Fiji Standard Time", "+12", "+12"),
    ("GMT Standard Time", "GMT", "BST"),
    ("GTB Standard Time", "EET", "EEST"),
    ("Georgian Standard Time", "+04", "+04"),
    ("Greenland Standard Time", "-02", "-01"),
    ("Greenwich Standard Time", "GMT", "GMT"),
    ("Haiti Standard Time", "EST", "EDT"),
    ("Hawaiian Standard Time", "HST", "HST"),
    ("India Standard Time", "IST", "IST"),
    ("Iran Standard Time", "+0330", "+0330"),
    ("Israel Standard Time", "IST", "IDT"),
    ("Jordan Standard Time", "+03", "+03"),
    ("Kaliningrad Standard Time", "EET", "EET"),
    ("Korea Standard Time", "KST", "KST"),
    ("Libya Standard Time", "EET", "EET"),
    ("Line Islands Standard Time", "+14", "+14"),
    ("Lord Howe Standard Time", "+1030", "+11"),
    ("Magadan Standard Time", "+11", "+11"),
    ("Magallanes Standard Time", "-03", "-03"),
    ("Marquesas Standard Time", "-0930", "-0930"),
    ("Mauritius Standard Time", "+04", "+04"),
    ("Middle East Standard Time", "EET", "EEST"),
    ("Montevideo Standard Time", "-03", "-03"),
    ("Morocco Standard Time", "+00", "+01"),
    ("Mountain Standard Time", "MST", "MDT"),
    ("Mountain Standard Time (Mexico)", "MST", "MST"),
    ("Myanmar Standard Time", "+0630", "+0630"),
    ("N. Central Asia Standard Time", "+07", "+07"),
    ("Namibia Standard Time", "CAT", "CAT"),
    ("Nepal Standard Time", "+0545", "+0545"),
    ("New Zealand Standard Time", "NZST", "NZDT"),
    ("Newfoundland Standard Time", "NST", "NDT"),
    ("Norfolk Standard Time", "+11", "+12"),
    ("North Asia East Standard Time", "+08", "+08"),
    ("North Asia Standard Time", "+07", "+07"),
    ("North Korea Standard Time", "KST", "KST"),
    ("Omsk Standard Time", "+06", "+06"),
    ("Pacific SA Standard Time", "-04", "-03"),
    ("Pacific Standard Time", "PST", "PDT"),
    ("Pacific Standard Time (Mexico)", "PST", "PDT"),
    ("Pakistan Standard Time", "PKT", "PKT"),
    ("Paraguay Standard Time", "-04", "-03"),
    ("Qyzylorda Standard Time", "+05", "+05"),
    ("Romance Standard Time", "CET", "CEST"),
    ("Russia Time Zone 10", "+11", "+11"),
    ("Russia Time Zone 11", "+12", "+12"),
    ("Russia Time Zone 3", "+04", "+04"),
    ("Russian Standard Time", "MSK", "MSK"),
    ("SA Eastern Standard Time", "-03", "-03"),
    ("SA Pacific Standard Time", "-05", "-05"),
    ("SA Western Standard Time", "-04", "-04"),
    ("SE Asia Standard Time", "+07", "+07"),
    ("Saint Pierre Standard Time", "-03", "-02"),
    ("Sakhalin Standard Time", "+11", "+11"),
    ("Samoa Standard Time", "+13", "+13"),
    ("Sao Tome Standard Time", "GMT", "GMT"),
    ("Saratov Standard Time", "+04", "+04"),
    ("Singapore Standard Time", "+08", "+08"),
    ("South Africa Standard Time", "SAST", "SAST"),
    ("South Sudan Standard Time", "CAT", "CAT"),
    ("Sri Lanka Standard Time", "+0530", "+0530"),
    ("Sudan Standard Time", "CAT", "CAT"),
    ("Syria Standard Time", "+03", "+03"),
    ("Taipei Standard Time", "CST", "CST"),
    ("Tasmania Standard Time", "AEST", "AEDT"),
    ("Tocantins Standard Time", "-03", "-03"),
    ("Tokyo Standard Time", "JST", "JST"),
    ("Tomsk Standard Time", "+07", "+07"),
    ("Tonga Standard Time", "+13", "+13"),
    ("Transbaikal Standard Time", "+09", "+09"),
    ("Turkey Standard Time", "+03", "+03"),
    ("Turks And Caicos Standard Time", "EST", "EDT"),
    ("US Eastern Standard Time", "EST", "EDT"),
    ("US Mountain Standard Time", "MST", "MST"),
    ("UTC", "UTC", "UTC"),
    ("UTC+12", "+12", "+12"),
    ("UTC+13", "+13", "+13"),
    ("UTC-02", "-02", "-02"),
    ("UTC-08", "-08", "-08"),
    ("UTC-09", "-09", "-09"),
    ("UTC-11", "-11", "-11"),
    ("Ulaanbaatar Standard Time", "+08", "+08"),
    ("Venezuela Standard Time", "-04", "-04"),
    ("Vladivostok Standard Time", "+10", "+10"),
    ("Volgograd Standard Time", "MSK", "MSK"),
    ("W. Australia Standard Time", "AWST", "AWST"),
    ("W. Central Africa Standard Time", "WAT", "WAT"),
    ("W. Europe Standard Time", "CET", "CEST"),
    ("W. Mongolia Standard Time", "+07", "+07"),
    ("West Asia Standard Time", "+05", "+05"),
    ("West Bank Standard Time", "EET", "EEST"),
    ("West Pacific Standard Time", "+10", "+10"),
    ("Yakutsk Standard Time", "+09", "+09"),
    ("Yukon Standard Time", "MST", "MST"),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The zones of the tests of Go: `usPacific` and `aus`.
    #[test]
    fn daylight_time() {
        let change = |month, week, hour: i64| Transition { month, week, weekday: 0, secs: hour * 3600 };
        let zone = |bias, std_name: &str, dst_name: &str, changes| {
            let (std_name, dst_name) = (std_name.to_owned(), dst_name.to_owned());
            LocalZone::new(&Info { bias, std_bias: 0, dst_bias: -60, key: String::new(), std_name, dst_name, changes })
        };
        let pacific = Some((change(11, 1, 2), change(3, 2, 2)));
        let pacific = zone(480, "Pacific Standard Time", "Pacific Daylight Time", pacific);
        // 2026-03-08 10:00 UTC and 2026-11-01 09:00 UTC.
        for (t, want) in [
            (1_772_963_999, (-28800, "PST", false)),
            (1_772_964_000, (-25200, "PDT", true)),
            (1_793_523_599, (-25200, "PDT", true)),
            (1_793_523_600, (-28800, "PST", false)),
        ] {
            assert_eq!(pacific.at(t), want, "{t}");
        }
        // The daylight time spans the turn of the year. 2026-04-04 16:00 UTC and 2026-10-03 16:00 UTC.
        let aus = zone(
            -600,
            "AUS Eastern Standard Time",
            "AUS Eastern Daylight Time",
            Some((change(4, 1, 3), change(10, 1, 2))),
        );
        for (t, want) in [
            (1_767_225_600, (39600, "AEDT", true)),
            (1_775_318_399, (39600, "AEDT", true)),
            (1_775_318_400, (36000, "AEST", false)),
            (1_791_043_199, (36000, "AEST", false)),
            (1_791_043_200, (39600, "AEDT", true)),
        ] {
            assert_eq!(aus.at(t), want, "{t}");
        }
        let unknown = zone(-90, "Some Zone", "Other Zone", None);
        assert_eq!(unknown.at(0), (5400, "SZ", false));
    }

    #[test]
    fn localized_names() {
        let info = |key: &str| Info {
            bias: -480,
            std_bias: 0,
            dst_bias: 0,
            key: key.to_owned(),
            std_name: "\u{4e2d}\u{56fd}\u{6807}\u{51c6}\u{65f6}\u{95f4}".to_owned(),
            dst_name: String::new(),
            changes: None,
        };
        assert_eq!(LocalZone::new(&info("China Standard Time")).at(0), (28800, "CST", false));
        assert_eq!(LocalZone::new(&info("Unknown")).at(0), (28800, "", false));
    }

    #[test]
    fn abbreviations_are_sorted() {
        assert!(ABBREVIATIONS.is_sorted_by(|a, b| a.0 < b.0));
    }
}
