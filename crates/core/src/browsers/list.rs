//! Which browsers there are and where they keep their data. Every place has a source; the shared ones are the constants
//! below. A place that does not exist costs one question to the system, so rare browsers are in here as well. The winapp2
//! rules for all of them are switched off, see [`answers_for`].

use crate::finding::wildcard;
use Engine::{Chromium, Firefox};
use Spot::*;

/// Chromium-based browsers name only their own folder, the rest is the same everywhere. Linux splits data and cache.
const CHROMIUM: &str = "https://chromium.googlesource.com/chromium/src/+/main/docs/user_data_dir.md";
/// `GetUserDataDirectoryHome`, `AppendFromAppData`: `~/.mozilla`, since version 147 also `$XDG_CONFIG_HOME/mozilla`
const MOZILLA: &str = "https://github.com/mozilla-firefox/firefox/blob/main/toolkit/xre/nsXREDirProvider.cpp";
/// Folders of the browsers without public source, under Windows. The same list is built into this program.
const WINAPP2: &str = "https://github.com/MoscaDotTo/Winapp2/blob/master/Non-CCleaner/Winapp2.ini";
/// Folders and process names under Linux
const PSD: &str = "https://github.com/graysky2/profile-sync-daemon/tree/master/common/browsers";
/// Folders of Flatpak and Snap versions, one file per browser
const BLEACHBIT: &str = "https://github.com/bleachbit/bleachbit/tree/master/cleaners";
/// `--persist` in the manifests; without it a Flatpak has its own `XDG_CONFIG_HOME` and `XDG_CACHE_HOME`:
/// <https://docs.flatpak.org/en/latest/conventions.html#xdg-base-directories>
const FLATHUB: &str = "https://github.com/flathub";
/// `persist` and `--user-data-dir` in the manifests
const SCOOP: &str = "https://github.com/ScoopInstaller/Extras/tree/master/bucket";
/// Channels and `Brave-Origin`, for Linux; under Windows the names are the same
const BRAVE: &str = "https://github.com/brave/brave-core/blob/master/chromium_src/chrome/common/chrome_paths_linux.cc";
/// Folders of the Linux versions without public source, as security programs look for them. Also
/// <https://github.com/netblue30/firejail/tree/master/etc>
const BEATS: &str = "https://github.com/elastic/beats/blob/main/x-pack/osquerybeat/ext/osquery-extension/pkg/browserhistory/browsers.go";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Engine {
    Chromium,
    Firefox,
}

/// A place where a browser keeps its profiles. For Chromium the "User Data" folder, for Firefox the one with
/// `profiles.ini`. Paths are written with `/`.
#[derive(Clone, Copy, Debug)]
pub(super) enum Spot {
    /// Windows: `%LOCALAPPDATA%`, data and cache together
    Local(&'static str),
    /// Windows: `%APPDATA%`, the cache at the same place in `%LOCALAPPDATA%`
    Roaming(&'static str),
    /// Windows: an app from the Store (package, path), its `%LOCALAPPDATA%` lies in the package
    StoreLocal(&'static str, &'static str),
    /// The same with `%APPDATA%`
    StoreRoaming(&'static str, &'static str),
    /// Windows: kept by Scoop beside the program, `~/scoop/persist`
    Scoop(&'static str),
    /// Windows: PortableApps, in the profile or on the system drive
    Portable(&'static str),
    /// Linux: `$XDG_CONFIG_HOME`, the cache at the same place in `$XDG_CACHE_HOME`
    Config(&'static str),
    /// Linux: below the profile folder, the cache in `$XDG_CACHE_HOME`
    Home(&'static str, &'static str),
    /// Linux: a Flatpak (app, path), like `Config`
    Flatpak(&'static str, &'static str),
    /// Linux: a Flatpak (app, data, cache), like `Home`
    FlatpakHome(&'static str, &'static str, &'static str),
    /// Linux: a Snap (data, cache), both below `~/snap`
    Snap(&'static str, &'static str),
}

pub(super) struct Browser {
    /// Part of the ID of every finding, never change it
    pub id: &'static str,
    pub name: &'static str,
    pub engine: Engine,
    /// Mail programs: their databases are not traces of surfing, only the cache goes
    pub cache_only: bool,
    /// Process names without `.exe`. Should one be wrong, the file every browser holds while it runs still protects it,
    /// see `sweep::lock`.
    pub programs: &'static [&'static str],
    pub spots: &'static [Spot],
    #[allow(dead_code, reason = "the evidence, a test sees to it that nobody forgets it")]
    pub sources: &'static [&'static str],
}

const fn browser(
    id: &'static str,
    name: &'static str,
    engine: Engine,
    programs: &'static [&'static str],
    spots: &'static [Spot],
    sources: &'static [&'static str],
) -> Browser {
    Browser { id, name, engine, cache_only: false, programs, spots, sources }
}

const fn mail(browser: Browser) -> Browser {
    Browser { cache_only: true, ..browser }
}

/// What the winapp2 list calls some of them
const ALSO: &[&str] =
    &["Mozilla Firefox", "Yandex", "Coc Coc", "FlashPeak SlimJet", "Mullvad", "IceCat", "QQBrowser", "UC"];

/// The rules winapp2 has for every browser: the same names each time, behind the name of the browser. Not offered here, on
/// purpose:
/// - Passwords, bookmarks and their backups, saved addresses, extensions and what they keep (also `Extension State`), apps,
///   synchronisation, permissions, protection (certificates, Safe Browsing, HSTS), licences for videos.
/// - `Ya Autofill Data` of Yandex: nobody describes what is in it, and it may be saved addresses and cards.
/// - What the user has chosen: watched prices and parcels (`commerce_subscription_db`, `parcel_tracking_db`), groups of tabs
///   shared with others (`DataSharing`), sites that may send messages (`GCM Store`, `EdgePushStorage`), and the start page of
///   Yandex (`Tablo`, `Wallpapers`).
/// - `shared_proto_db`: many parts of the browser keep their state in it, so only the downloads go from it.
/// - Parts of living databases (`*-journal`, `*.log`, `*.ldb`, `CURRENT`, `LOCK`): without them the browser loses data.
/// - Copies of damaged files that may hold the passwords (`logins.json.corrupt`). Those of databases go.
/// - What comes back right away (`OriginTrials`, `Optimization*`, `Avatars`, `Module Info Cache`, lists for autoplay).
///
/// A test compares all other places with the ones this module knows.
const TOPICS: &[&str] = &[
    "Autocomplete History",
    "Autofill Data",
    "Autofill Data & Search Engine Preferences",
    "Autoplay Preferences",
    "Bookmark Backups",
    "Bookmark Favicons",
    "Caches",
    "Default App Handlers",
    "Download History",
    "DRM Data",
    "Extension Cookies",
    "Pinned Tabs",
    "Privacy Sandbox",
    "Progressive Web Apps",
    "Saved Usernames & Passwords",
    "Security & Threat Detection",
    "Shopping Insights",
    "Storage Quota Manager",
    "Sync Data",
    "Synced Tabs",
    "Telemetry",
    "Web Browsing Cookies",
    "Web Browsing History",
    "Web Browsing Session",
    "Web Browsing Session Backups",
    "Web Storage",
    "Website Permissions",
];

/// Is this winapp2 entry about a browser of ours? Then it is left out: it would take whole files by pattern, without the
/// list of kept sites and without asking whether the browser runs.
pub(crate) fn answers_for(entry: &str) -> bool {
    let entry = entry.trim_end_matches('*').trim_end();
    TOPICS.iter().any(|topic| {
        entry.strip_suffix(topic).and_then(|name| name.strip_suffix(' ')).is_some_and(|name| {
            ALSO.contains(&name) || BROWSERS.iter().any(|browser| browser.name.eq_ignore_ascii_case(name))
        })
    })
}

/// Topics that also have places outside of the data of the browser: reports beside it, notes of the setup, pictures, tabs.
const ELSEWHERE: &[&str] =
    &["Bookmark Favicons", "Caches", "Telemetry", "Web Browsing Session", "Web Browsing Session Backups"];

/// Does this module answer for this folder or key of a winapp2 entry? If not, it stays with winapp2, so nothing gets lost.
pub(crate) fn takes(entry: &str, path: &str) -> bool {
    let topic = entry.trim_end_matches('*').trim_end();
    answers_for(entry) && (!ELSEWHERE.iter().any(|end| topic.ends_with(&format!(" {end}"))) || inside(path))
}

/// Is this place in the data of one of our browsers, or above it? Written as winapp2 writes it, with `*`.
fn inside(path: &str) -> bool {
    let path = path.to_lowercase();
    let parts: Vec<&str> = path.split('\\').collect();
    let meets = |root: String| {
        let root = root.to_lowercase().replace('/', "\\");
        parts.iter().zip(root.split('\\')).all(|(part, name)| wildcard(part, name))
    };
    parts.contains(&"user data")
        || BROWSERS.iter().flat_map(|browser| browser.spots).any(|spot| match spot {
            Local(path) => meets(format!("%LocalAppData%/{path}")),
            Roaming(path) => ["", "Local"].iter().any(|kind| meets(format!("%{kind}AppData%/{path}"))),
            StoreLocal(package, path) => meets(format!("%LocalAppData%/Packages/{package}/LocalCache/Local/{path}")),
            StoreRoaming(package, path) => ["Roaming", "Local"]
                .iter()
                .any(|kind| meets(format!("%LocalAppData%/Packages/{package}/LocalCache/{kind}/{path}"))),
            _ => false,
        })
}

pub(super) const BROWSERS: &[Browser] = &[
    // Chromium family
    browser(
        "chrome",
        "Google Chrome",
        Chromium,
        &["chrome"],
        &[
            Local("Google/Chrome/User Data"),
            Portable("GoogleChromePortable/Data/profile"),
            Config("google-chrome"),
            Flatpak("com.google.Chrome", "google-chrome"),
            Snap("google-chrome/current/.config/google-chrome", "google-chrome/current/.cache/google-chrome"),
        ],
        &[CHROMIUM, FLATHUB, "https://portableapps.com/node/64129"],
    ),
    browser(
        "chrome-beta",
        "Google Chrome Beta",
        Chromium,
        &["chrome"],
        &[Local("Google/Chrome Beta/User Data"), Config("google-chrome-beta")],
        &[CHROMIUM],
    ),
    browser(
        "chrome-dev",
        "Google Chrome Dev",
        Chromium,
        &["chrome"],
        &[
            Local("Google/Chrome Dev/User Data"),
            Config("google-chrome-unstable"),
            Flatpak("com.google.ChromeDev", "google-chrome-unstable"),
            Flatpak("com.google.ChromeDev", "google-chrome"),
        ],
        &[CHROMIUM, BLEACHBIT],
    ),
    browser(
        "chrome-canary",
        "Google Chrome Canary",
        Chromium,
        &["chrome"],
        &[Local("Google/Chrome SxS/User Data"), Config("google-chrome-canary")],
        &[CHROMIUM],
    ),
    browser(
        "chrome-testing",
        "Google Chrome for Testing",
        Chromium,
        &["chrome"],
        &[Local("Google/Chrome for Testing/User Data"), Config("google-chrome-for-testing")],
        &[CHROMIUM],
    ),
    browser(
        "chromium",
        "Chromium",
        Chromium,
        // Ubuntu's Snap and Windows call it "chrome", Fedora "chromium-browser"
        &["chromium", "chromium-browser", "chrome"],
        &[
            Local("Chromium/User Data"),
            Scoop("chromium/User Data"),
            Scoop("ungoogled-chromium/User Data"),
            Config("chromium"),
            Flatpak("org.chromium.Chromium", "chromium"),
            Flatpak("io.github.ungoogled_software.ungoogled_chromium", "chromium"),
            Snap("chromium/common/chromium", "chromium/common/.cache/chromium"),
        ],
        &[
            CHROMIUM,
            FLATHUB,
            SCOOP,
            PSD,
            "https://git.launchpad.net/~chromium-team/chromium-browser/+git/snap-from-source",
        ],
    ),
    browser(
        "edge",
        "Microsoft Edge",
        Chromium,
        &["msedge"],
        &[Local("Microsoft/Edge/User Data"), Config("microsoft-edge"), Flatpak("com.microsoft.Edge", "microsoft-edge")],
        &["https://learn.microsoft.com/en-us/deployedge/edge-learnmore-create-user-directory-vars", FLATHUB, BLEACHBIT],
    ),
    browser(
        "edge-beta",
        "Microsoft Edge Beta",
        Chromium,
        &["msedge"],
        &[Local("Microsoft/Edge Beta/User Data"), Config("microsoft-edge-beta")],
        &[WINAPP2, BLEACHBIT],
    ),
    browser(
        "edge-dev",
        "Microsoft Edge Dev",
        Chromium,
        &["msedge"],
        &[
            Local("Microsoft/Edge Dev/User Data"),
            Config("microsoft-edge-dev"),
            Flatpak("com.microsoft.EdgeDev", "microsoft-edge-dev"),
        ],
        &[WINAPP2, FLATHUB, BEATS],
    ),
    browser(
        "edge-canary",
        "Microsoft Edge Canary",
        Chromium,
        &["msedge"],
        &[Local("Microsoft/Edge SxS/User Data"), Config("microsoft-edge-canary")],
        &[WINAPP2, BEATS],
    ),
    browser(
        "brave",
        "Brave",
        Chromium,
        &["brave"],
        &[
            Local("BraveSoftware/Brave-Browser/User Data"),
            Scoop("brave/User Data"),
            Config("BraveSoftware/Brave-Browser"),
            Flatpak("com.brave.Browser", "BraveSoftware/Brave-Browser"),
            Snap(
                "brave/current/.config/BraveSoftware/Brave-Browser",
                "brave/current/.cache/BraveSoftware/Brave-Browser",
            ),
        ],
        &[BRAVE, BLEACHBIT, FLATHUB, SCOOP],
    ),
    browser(
        "brave-beta",
        "Brave Beta",
        Chromium,
        &["brave"],
        &[Local("BraveSoftware/Brave-Browser-Beta/User Data"), Config("BraveSoftware/Brave-Browser-Beta")],
        &[BRAVE],
    ),
    browser(
        "brave-nightly",
        "Brave Nightly",
        Chromium,
        &["brave"],
        &[Local("BraveSoftware/Brave-Browser-Nightly/User Data"), Config("BraveSoftware/Brave-Browser-Nightly")],
        &[BRAVE],
    ),
    browser(
        "brave-origin",
        "Brave Origin",
        Chromium,
        &["brave"],
        &[Local("BraveSoftware/Brave-Origin/User Data"), Config("BraveSoftware/Brave-Origin")],
        &[BRAVE, WINAPP2],
    ),
    browser(
        "vivaldi",
        "Vivaldi",
        Chromium,
        &["vivaldi", "vivaldi-bin"],
        &[
            Local("Vivaldi/User Data"),
            Scoop("vivaldi/User Data"),
            Config("vivaldi"),
            Flatpak("com.vivaldi.Vivaldi", "vivaldi"),
            Snap("vivaldi/current/.config/vivaldi", "vivaldi/current/.cache/vivaldi"),
        ],
        &[WINAPP2, PSD, BLEACHBIT, FLATHUB, SCOOP],
    ),
    browser("vivaldi-snapshot", "Vivaldi Snapshot", Chromium, &["vivaldi-bin"], &[Config("vivaldi-snapshot")], &[PSD]),
    browser(
        "opera",
        "Opera",
        Chromium,
        &["opera"],
        &[
            Roaming("Opera Software/Opera Stable"),
            Scoop("opera/profile"),
            Config("opera"),
            Flatpak("com.opera.Opera", "opera"),
            Snap("opera/current/.config/opera", "opera/current/.cache/opera"),
        ],
        &["https://forums.opera.com/post/362944", PSD, BLEACHBIT, FLATHUB, SCOOP],
    ),
    browser(
        "opera-gx",
        "Opera GX",
        Chromium,
        &["opera"],
        &[Roaming("Opera Software/Opera GX Stable"), Config("opera-gx"), Flatpak("com.opera.opera-gx", "opera-gx")],
        &[
            "https://forums.opera.com/post/365934",
            WINAPP2,
            "https://github.com/flathub/com.opera.opera-gx/blob/master/cobalt.ini",
        ],
    ),
    browser("opera-air", "Opera Air", Chromium, &["opera"], &[Roaming("Opera Software/Opera Air Stable")], &[WINAPP2]),
    browser(
        "opera-beta",
        "Opera Beta",
        Chromium,
        &["opera", "opera-beta"],
        &[Roaming("Opera Software/Opera Next"), Config("opera-beta")],
        &[WINAPP2, PSD],
    ),
    browser(
        "opera-developer",
        "Opera Developer",
        Chromium,
        &["opera", "opera-developer"],
        &[Roaming("Opera Software/Opera Developer"), Config("opera-developer")],
        &[WINAPP2, PSD],
    ),
    browser(
        "yandex",
        "Yandex Browser",
        Chromium,
        &["browser", "yandex_browser"],
        &[
            Local("Yandex/YandexBrowser/User Data"),
            Config("yandex-browser"),
            Flatpak("ru.yandex.Browser", "yandex-browser"),
        ],
        &[
            WINAPP2,
            FLATHUB,
            BEATS,
            "https://github.com/netblue30/firejail/blob/master/etc/profile-m-z/yandex-browser.profile",
        ],
    ),
    browser(
        "yandex-beta",
        "Yandex Browser Beta",
        Chromium,
        &["browser", "yandex_browser"],
        &[Config("yandex-browser-beta")],
        &["https://github.com/netblue30/firejail/blob/master/etc/profile-m-z/yandex-browser.profile"],
    ),
    browser(
        "thorium",
        "Thorium",
        Chromium,
        &["thorium"],
        &[Local("Thorium/User Data"), Scoop("thorium/USER_DATA"), Config("thorium")],
        &[WINAPP2, SCOOP, "https://github.com/Alex313031/thorium/blob/main/other/thor_ver_linux/wrapper-avx2"],
    ),
    browser(
        "helium",
        "Helium",
        Chromium,
        &["helium", "chrome"],
        &[Local("imput/Helium/User Data"), Scoop("helium/User Data"), Config("net.imput.helium")],
        &[
            WINAPP2,
            SCOOP,
            "https://github.com/imputnet/helium/blob/main/patches/helium/linux/change-chromium-branding.patch",
        ],
    ),
    browser(
        "arc",
        "Arc",
        Chromium,
        &["arc"],
        &[StoreLocal("TheBrowserCompany.Arc_ttt1ap7aakyb4", "Arc/User Data")],
        &[WINAPP2],
    ),
    browser("comet", "Comet", Chromium, &["comet"], &[Local("Perplexity/Comet/User Data")], &[WINAPP2]),
    browser(
        "iridium",
        "Iridium",
        Chromium,
        &["iridium"],
        &[Local("Iridium/User Data"), Config("iridium")],
        &[WINAPP2, "https://github.com/iridium-browser/iridium-browser/blob/HEAD/chrome/common/chrome_paths_linux.cc"],
    ),
    browser(
        "cromite",
        "Cromite",
        Chromium,
        &["chrome"],
        &[Local("Cromite/User Data"), Scoop("cromite/User Data")],
        &[WINAPP2, SCOOP],
    ),
    browser(
        "supermium",
        "Supermium",
        Chromium,
        &["chrome", "supermium"],
        &[Local("Supermium/User Data"), Scoop("supermium/User Data")],
        &[WINAPP2, SCOOP],
    ),
    browser("whale", "Naver Whale", Chromium, &["whale"], &[Local("Naver/Naver Whale/User Data")], &[WINAPP2]),
    browser(
        "samsung",
        "Samsung Internet",
        Chromium,
        &["samsunginternet"],
        &[Local("Samsung/Internet/User Data")],
        &[WINAPP2],
    ),
    browser("maxthon", "Maxthon", Chromium, &["maxthon"], &[Local("Maxthon/User Data")], &[WINAPP2]),
    browser("coccoc", "Cốc Cốc", Chromium, &["browser"], &[Local("CocCoc/Browser/User Data")], &[WINAPP2]),
    browser("cent", "Cent Browser", Chromium, &["chrome"], &[Local("CentBrowser/User Data")], &[WINAPP2]),
    browser("dragon", "Comodo Dragon", Chromium, &["dragon"], &[Local("Comodo/Dragon/User Data")], &[WINAPP2]),
    browser(
        "epic",
        "Epic Privacy Browser",
        Chromium,
        &["epic"],
        &[Local("Epic Privacy Browser/User Data")],
        &[WINAPP2],
    ),
    browser("slimjet", "Slimjet", Chromium, &["slimjet"], &[Local("Slimjet/User Data")], &[WINAPP2]),
    browser(
        "ecosia",
        "Ecosia Browser",
        Chromium,
        &["ecosiabrowser", "ecosia"],
        &[Local("EcosiaBrowser/User Data")],
        &[WINAPP2],
    ),
    browser(
        "avast",
        "Avast Secure Browser",
        Chromium,
        &["avastbrowser"],
        &[Local("Avast Software/Browser/User Data")],
        &[WINAPP2],
    ),
    browser("avg", "AVG Secure Browser", Chromium, &["avgbrowser"], &[Local("AVG/Browser/User Data")], &[WINAPP2]),
    browser("avira", "Avira Secure Browser", Chromium, &["avira"], &[Local("Avira/Browser/User Data")], &[WINAPP2]),
    browser(
        "norton",
        "Norton Secure Browser",
        Chromium,
        &["nortonbrowser"],
        &[Local("Norton/Browser/User Data")],
        &[WINAPP2],
    ),
    browser("norton-neo", "Norton Neo", Chromium, &["neo"], &[Local("NEO/User Data")], &[WINAPP2]),
    browser(
        "ccleaner",
        "CCleaner Browser",
        Chromium,
        &["ccleanerbrowser"],
        &[Local("CCleaner Browser/User Data")],
        &[WINAPP2],
    ),
    browser("aol", "AOL Shield", Chromium, &["aolshield"], &[Local("AOL/AOL Shield/User Data")], &[WINAPP2]),
    browser(
        "browseros",
        "BrowserOS",
        Chromium,
        &["browseros", "chrome"],
        &[Local("BrowserOS/BrowserOS/User Data")],
        &[WINAPP2],
    ),
    browser(
        "genspark",
        "Genspark Browser",
        Chromium,
        &["genspark", "gensparkbrowser"],
        &[Local("GensparkSoftware/Genspark-Browser/User Data")],
        &[WINAPP2],
    ),
    browser(
        "ghost",
        "Ghost Browser",
        Chromium,
        &["ghost", "ghostbrowser"],
        &[Local("GhostBrowser/User Data")],
        &[WINAPP2],
    ),
    browser("jatter", "Jatter", Chromium, &["jatter"], &[Local("Jatter/Jatter/User Data")], &[WINAPP2]),
    browser("shift", "Shift", Chromium, &["shift"], &[Local("Shift/User Data")], &[WINAPP2]),
    browser("sigma", "Sigma", Chromium, &["sigma"], &[Local("Sigma/User Data")], &[WINAPP2]),
    browser("ulaa", "Ulaa", Chromium, &["ulaa"], &[Local("Zoho/Ulaa/User Data")], &[WINAPP2]),
    browser("uc", "UC Browser", Chromium, &["ucbrowser"], &[Local("UC/User Data")], &[WINAPP2]),
    browser("wavebox", "Wavebox", Chromium, &["wavebox", "waveboxapp"], &[Local("Waveboxapp/User Data")], &[WINAPP2]),
    browser("qq", "QQ Browser", Chromium, &["qqbrowser"], &[Local("Tencent/QQBrowser/User Data")], &[WINAPP2]),
    browser("360", "360 Secure Browser", Chromium, &["360se", "360se6"], &[Roaming("360se6/User Data")], &[WINAPP2]),
    browser("1browser", "1Browser", Chromium, &["1browser"], &[Local("1browser/1browser/User Data")], &[WINAPP2]),
    browser(
        "sleipnir",
        "Sleipnir",
        Chromium,
        &["sleipnir"],
        &[Roaming("Fenrir Inc/Sleipnir5/setting/modules/ChromiumViewer")],
        &[WINAPP2],
    ),
    // Firefox family
    browser(
        "firefox",
        "Firefox",
        Firefox,
        &["firefox", "firefox-bin", "firefox-esr"],
        &[
            Roaming("Mozilla/Firefox"),
            StoreRoaming("Mozilla.Firefox_n80bbvh6b1yt2", "Mozilla/Firefox"),
            Scoop("firefox/profile"),
            Scoop("firefox-esr/profile"),
            Portable("FirefoxPortable/Data/profile"),
            Home(".mozilla/firefox", "mozilla/firefox"),
            Config("mozilla/firefox"),
            FlatpakHome("org.mozilla.firefox", ".mozilla/firefox", "mozilla/firefox"),
            Flatpak("org.mozilla.firefox", "mozilla/firefox"),
            Snap("firefox/common/.mozilla/firefox", "firefox/common/.cache/mozilla/firefox"),
        ],
        &[
            MOZILLA,
            WINAPP2,
            FLATHUB,
            SCOOP,
            "https://github.com/canonical/firefox-snap/blob/stable/snapcraft.yaml",
            "https://portableapps.com/node/68078",
        ],
    ),
    browser(
        "librewolf",
        "LibreWolf",
        Firefox,
        &["librewolf"],
        &[
            Roaming("librewolf"),
            StoreRoaming("31856maltejur.LibreWolf_ssmwz6s360tct", "librewolf"),
            Scoop("librewolf"),
            Home(".librewolf", "librewolf"),
            Config("librewolf/librewolf"),
            FlatpakHome("io.gitlab.librewolf-community", ".librewolf", "librewolf"),
            Flatpak("io.gitlab.librewolf-community", "librewolf/librewolf"),
        ],
        &[WINAPP2, BLEACHBIT, FLATHUB, SCOOP],
    ),
    browser(
        "waterfox",
        "Waterfox",
        Firefox,
        &["waterfox", "waterfox-bin"],
        &[
            Roaming("Waterfox"),
            Scoop("waterfox/profile"),
            Home(".waterfox", "waterfox"),
            FlatpakHome("net.waterfox.waterfox", ".waterfox", "waterfox"),
        ],
        &[WINAPP2, BLEACHBIT, FLATHUB, SCOOP],
    ),
    browser(
        "zen",
        "Zen",
        Firefox,
        &["zen", "zen-bin"],
        &[
            Roaming("zen"),
            Scoop("zen-browser/profile"),
            Home(".zen", "zen"),
            Config("zen"),
            FlatpakHome("app.zen_browser.zen", ".zen", "zen"),
            Flatpak("app.zen_browser.zen", "zen"),
            Snap("zen/common/.zen", "zen/common/.cache/zen"),
        ],
        &[
            WINAPP2,
            BLEACHBIT,
            FLATHUB,
            SCOOP,
            // ~/.config/zen since 1.18.6b
            "https://newreleases.io/project/github/zen-browser/desktop/release/1.18.6b",
        ],
    ),
    browser(
        "floorp",
        "Floorp",
        Firefox,
        &["floorp", "floorp-bin"],
        &[
            Roaming("Floorp"),
            Scoop("floorp/data"),
            Home(".floorp", "floorp"),
            FlatpakHome("one.ablaze.floorp", ".floorp", "floorp"),
        ],
        &[WINAPP2, FLATHUB, SCOOP],
    ),
    browser(
        "firedragon",
        "FireDragon",
        Firefox,
        &["firedragon"],
        &[Home(".firedragon", "firedragon"), FlatpakHome("org.garudalinux.firedragon", ".firedragon", "firedragon")],
        &["https://github.com/flathub/org.garudalinux.firedragon"],
    ),
    browser(
        "mullvad",
        "Mullvad Browser",
        Firefox,
        &["mullvadbrowser", "mullvadbrowser.real"],
        &[
            Roaming("Mullvad/MullvadBrowser"),
            Home(".mullvad/mullvadbrowser", "mullvad/mullvadbrowser"),
            FlatpakHome("net.mullvad.MullvadBrowser", ".mullvad/mullvadbrowser", "mullvad/mullvadbrowser"),
        ],
        &[WINAPP2, "https://github.com/flathub/net.mullvad.MullvadBrowser"],
    ),
    browser(
        "icecat",
        "GNU IceCat",
        Firefox,
        &["icecat"],
        &[Roaming("Mozilla/icecat"), Home(".mozilla/icecat", "mozilla/icecat")],
        &[WINAPP2, PSD],
    ),
    browser(
        "seamonkey",
        "SeaMonkey",
        Firefox,
        &["seamonkey"],
        &[Roaming("Mozilla/SeaMonkey"), Home(".mozilla/seamonkey", "mozilla/seamonkey")],
        &[WINAPP2, PSD],
    ),
    browser(
        "palemoon",
        "Pale Moon",
        Firefox,
        &["palemoon"],
        &[
            Roaming("Moonchild Productions/Pale Moon"),
            Home(".moonchild productions/pale moon", "moonchild productions/pale moon"),
        ],
        &[WINAPP2, PSD],
    ),
    browser("basilisk", "Basilisk", Firefox, &["basilisk"], &[Roaming("Basilisk-Dev/Basilisk")], &[WINAPP2]),
    browser("mercury", "Mercury", Firefox, &["mercury"], &[Roaming("mercury")], &[WINAPP2]),
    browser("midori", "Midori", Firefox, &["midori"], &[Roaming("Midori")], &[WINAPP2]),
    browser("mypal", "Mypal", Firefox, &["mypal"], &[Roaming("Mypal68")], &[WINAPP2]),
    browser("artis", "ArtisBrowser", Firefox, &["artisbrowser"], &[Roaming("ArtistScope/ArtisBrowser")], &[WINAPP2]),
    mail(browser(
        "thunderbird",
        "Thunderbird",
        Firefox,
        // Betterbird uses the same folder
        &["thunderbird", "thunderbird-bin", "betterbird"],
        &[
            Roaming("Thunderbird"),
            StoreRoaming("MozillaThunderbird.MozillaThunderbirdRelease_h5892qc0xkpca", "Thunderbird"),
            StoreRoaming("MozillaThunderbird.MZLA_h5892qc0xkpca", "Thunderbird"),
            StoreRoaming("MozillaThunderbird.ThunderbirdBeta_h5892qc0xkpca", "Thunderbird"),
            Scoop("thunderbird/profile"),
            Home(".thunderbird", "thunderbird"),
            Config("thunderbird"),
            FlatpakHome("org.mozilla.Thunderbird", ".thunderbird", "thunderbird"),
            FlatpakHome("eu.betterbird.Betterbird", ".thunderbird", "thunderbird"),
            Snap("thunderbird/common/.thunderbird", "thunderbird/common/.cache/thunderbird"),
        ],
        &[MOZILLA, WINAPP2, FLATHUB, SCOOP, "https://github.com/ubuntu/thunderbird/blob/stable/snapcraft.yaml"],
    )),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn winapp2_leaves_our_browsers_to_us_and_nothing_else() {
        let list = include_str!("../../../../rules/winapp2/winapp2.ini");
        let names = list.lines().filter_map(|line| line.trim().strip_prefix('[')?.strip_suffix(']'));
        // Browsers that are not in here stay with winapp2
        let others = ["BriskBard", "DuckDuckGo", "Lunascape Phoebe"];
        let mut ours = 0;
        for name in names {
            let of_a_browser = TOPICS.iter().any(|topic| name.ends_with(&format!(" {topic} *")));
            let expected = of_a_browser && !others.iter().any(|other| name.starts_with(other));
            assert_eq!(answers_for(name), expected, "{name}");
            ours += usize::from(expected);
        }
        assert!(ours > 1000, "only {ours}");
        for other in ["Mullvad VPN *", "Dragon Age: Origins *", "Chromium Embedded Framework *", "Opera *", "Caches *"]
        {
            assert!(!answers_for(other), "{other}");
        }
    }

    /// Every place winapp2 has for our browsers: it stays with winapp2, or this module knows it, or it is among what stays on
    /// purpose. A new one in the list makes this fail.
    #[test]
    fn no_place_of_winapp2_gets_lost() {
        // The reasons are at `TOPICS`
        const ON_PURPOSE: &str = "commerce_subscription_db,parcel_tracking_db,DataSharing,GCM Store,EdgePushStorage,\
            EdgePushStorageWithWinRt,Extension State,SmartScreen,YandexStore,Coccoc Notifications,newtab,Tablo*,Wallpapers,\
            OriginTrials,Optimization*,optimization*,Avatars,Module Info Cache,update_info.rss,Update State.json,\
            Last Browser,Last Version,times.json,LOG,LOG.old,LOCK,CURRENT,MANIFEST-*,*.ldb,*.log,*-journal,\
            ServerCertificate,cert9.db,ClientAuthRememberList.txt,SiteSecurityServiceState*,security_state,\
            notificationstore,notificationstore.json,serviceworker.txt,parent.lock,session*.json*,*.corrupt";
        const NEVER: &str = "Autofill Data,Autofill Data & Search Engine Preferences,Autoplay Preferences,\
            Bookmark Backups,Default App Handlers,DRM Data,Extension Cookies,Pinned Tabs,Privacy Sandbox,\
            Progressive Web Apps,Saved Usernames & Passwords,Security & Threat Detection,Sync Data,Website Permissions";
        let sources = [include_str!("mod.rs"), include_str!("traces.rs")].concat();
        let known: Vec<&str> = sources.split('"').flat_map(|text| text.split('/')).collect();
        let fine = |name: &str| {
            // Whatever is called like a cache is found by that
            name.to_lowercase().contains("cache")
                || ON_PURPOSE.split(',').any(|known| known == name)
                || known.iter().any(|known| wildcard(name, known) || wildcard(known, name) && known.len() > 2)
        };
        let list = include_str!("../../../../rules/winapp2/winapp2.ini");
        let (mut entry, mut elsewhere, mut ours, mut names) = ("", 0, 0, BTreeMap::new());
        for line in list.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
                entry = name;
            }
            let Some((_, value)) = line.split_once('=').filter(|(key, _)| key.contains("Key")) else { continue };
            let mut value = value.split('|');
            let (path, files) = (value.next().unwrap_or_default(), value.next().unwrap_or_default());
            let topic = TOPICS.iter().filter(|topic| entry.ends_with(&format!(" {topic} *")));
            let topic = topic.max_by_key(|topic| topic.len()).filter(|_| answers_for(entry));
            if !topic.is_some_and(|topic| !NEVER.split(',').any(|never| never == *topic)) {
                assert_eq!(takes(entry, path), topic.is_some());
                continue;
            }
            if !takes(entry, path) {
                elsewhere += 1;
                continue;
            }
            ours += 1;
            let parts: Vec<&str> = path.split('\\').collect();
            let is_root = |part: &&str| ["User Data", "Profiles", "ChromiumViewer"].contains(part);
            let root = parts.iter().position(is_root).or(parts.iter().position(|part| part.starts_with("Opera ")));
            let is_profile = |part: &&&str| {
                ["*", "Default", "_side_profiles", "Opera Stable", "Opera GX*", "Opera*"].contains(*part)
            };
            // The first folder below the profile, or files right in it
            match parts.iter().skip(root.map_or(parts.len(), |at| at + 1)).find(|part| !is_profile(part)) {
                Some(folder) => _ = names.entry(*folder).or_insert(entry),
                None => {
                    files.split(';').filter(|name| *name != "*").for_each(|name| _ = names.entry(name).or_insert(entry))
                }
            }
        }
        names.retain(|name, _| !fine(name));
        assert!(names.is_empty(), "{names:?}");
        assert!(elsewhere > 200 && ours > 3000, "{elsewhere} {ours}");
        // Beside the data, so they stay with winapp2
        for path in [
            r"%LocalAppData%\BraveSoftware\CrashReports",
            r"%ProgramFiles%\Google\Chrome*\Application\SetupMetrics",
            r"%AppData%\360safe\SoftMgr\Cache",
            r"HKCU\Software\Google\Chrome\StabilityMetrics",
        ] {
            assert!(!takes("Brave Telemetry *", path), "{path}");
        }
        assert!(!takes("Sleipnir Caches *", r"%AppData%\Fenrir Inc\Sleipnir5\setting\client\thumbnail"));
        for path in [r"%LocalAppData%\Google\Chrome*\User Data\*\Logs", r"%LocalAppData%\Google\Chrome*"] {
            assert!(takes("Google Chrome Telemetry *", path), "{path}");
        }
        assert!(takes("Google Chrome Pinned Tabs *", r"HKCU\Software\Google\Chrome\PreferenceMACs\Default"));
    }
}
