//! What the databases of the browsers call their tables, and in which order rows go. The first entry of every list is
//! the database whose number the user sees.

use super::profiles::below;
use crate::finding::{Bookmarks, Count, Except, Fields, FileSet, Rows, Stay, Step, Way};
use std::path::Path;

fn rows(profile: &Path, name: &str, count: Count, steps: Vec<Step>) -> Rows {
    Rows { db: below(profile, name), count, steps, fields: None, files: Vec::new() }
}

/// A database that only goes along
fn side(profile: &Path, name: &str, steps: &[Step]) -> Rows {
    rows(profile, name, Count::Of(&[]), steps.to_vec())
}

/// Files in one folder, by name
fn named(folder: &Path, names: &[&str]) -> FileSet {
    let only = names.iter().map(|name| (*name).to_owned()).collect();
    FileSet { only, deep: false, ..FileSet::all(folder.to_path_buf(), Way::ForGood) }
}

fn whole<'a>(profile: &'a Path, folders: &'a [&str]) -> impl Iterator<Item = FileSet> {
    folders.iter().map(|name| FileSet::all(below(profile, name), Way::ForGood))
}

/// All rows of these tables.
macro_rules! empty {
    ($($table:literal),+ $(,)?) => { [$(Step::Run($table, concat!("DELETE FROM \"", $table, "\""))),+] };
}

/// Files of a profile that name visited sites, each a small database or list the browser makes anew. What "Delete browsing
/// data" empties of them is in `RemoveEmbedderData` in
/// <https://github.com/chromium/chromium/blob/main/chrome/browser/browsing_data/chrome_browsing_data_remover_delegate.cc>.
/// The names of 360 are from the Winapp2 list.
const VISITED_FILES: &[&str] = &[
    // Fingerprints of all visited pages, for colouring links
    "Visited Links",
    "BrowsingTopics*",
    "Conversions*",
    "InterestGroups*",
    "PrivateAggregation*",
    "SharedStorage*",
    "heavy_ad_intervention_opt_out.db*",
    // Texts of open pages for the helpers with AI, and what those did
    "annotated_page_contents_db*",
    "CriticalActions.db*",
    // Sites that want to hear how fast they load
    "declarative_performance_observer.db*",
    "previews_opt_out.db*",
    "360History*",
];
/// The same in `Network`: servers and what they offer. An aborted write leaves a `*.tmp` with the same content.
/// <https://github.com/chromium/chromium/blob/main/chrome/browser/net/profile_network_context_service.cc>
const VISITED_NETWORK: &[&str] =
    &["Network Persistent State*", "SCT Auditing Pending Reports*", "Trust Tokens*", "*.tmp"];
/// The same as folders: tries of new functions per site, how sites behave in the background, hints for loading, shops.
/// The last three are from Edge and 360 (Winapp2 list).
const VISITED_FOLDERS: &[&str] = &[
    "PersistentOriginTrials",
    "Site Characteristics Database",
    "optimization_guide_hint_cache_store",
    "chrome_cart_db",
    "discounts_db",
    "discount_infos_db",
    "coupon_db",
    "EdgeCoupons",
    "PriceComparison",
    "HisDailyBackup",
];
/// What the settings note about visited sites by themselves: how much a site is used, whether media was played, which
/// questions were asked. The names are in
/// <https://github.com/chromium/chromium/blob/main/components/content_settings/core/browser/website_settings_registry.cc>,
/// `braveShieldsMetadata` in <https://github.com/brave/brave-core>. What the user has decided for a site stays:
/// permissions, zoom, notifications.
const VISITED_SETTINGS: &[(&[&str], &[&str])] = &[
    (
        &["profile", "content_settings", "exceptions"],
        &[
            "abusive_notification_permissions",
            "app_banner",
            "are_suspicious_notifications_allowlisted_by_user",
            "braveShieldsMetadata",
            "client_hints",
            "cookie_controls_metadata",
            "disruptive_notification_permissions",
            "fedcm_idp_registration",
            "fedcm_idp_signin",
            "fedcm_share",
            "file_system_last_picked_directory",
            "formfill_metadata",
            "http_allowed",
            "https_enforced",
            "initialized_translations",
            "intent_picker_auto_display",
            "media_engagement",
            "notification_interactions",
            "notification_permission_review",
            "permission_autoblocking_data",
            "site_engagement",
            "ssl_cert_decisions",
            "suspicious_notification_ids",
            "suspicious_notification_show_original",
            "suspicious_site_warning_data",
            "unused_site_permissions",
            "webauthn_ambient_signin_data",
        ],
    ),
    (&["login_detection"], &["oauth_signed_in_origins"]),
];

/// The same as "Delete browsing data" does: `HistoryBackend::DeleteAllHistory` in
/// <https://github.com/chromium/chromium/blob/main/components/history/core/browser/history_backend.cc> and what
/// [`VISITED_FILES`] names. Icons of bookmarks stay. `journeys…` and `edge_…` are tables of Brave and Edge, other browsers
/// do not have them. `data` is the folder above the profiles.
pub(crate) fn chromium_history(data: &Path, profile: &Path) -> Vec<Rows> {
    let bookmarked = || Stay::Bookmarked(Bookmarks::Chromium(profile.to_path_buf()));
    let main = empty![
        "visits",
        "visit_source",
        "visited_links",
        "keyword_search_terms",
        "segment_usage",
        "segments",
        "content_annotations",
        "context_annotations",
        "clusters_and_visits",
        "cluster_keywords",
        "cluster_visit_duplicates",
        "clusters",
        "journey_history_entries",
        "journey_continuation_queries",
        "journey_collection_items",
        "journey_collections",
        "journeys",
        "edge_keyword_search_terms_source",
        "edge_visits",
        "edge_favicons",
        "edge_urls",
        "urls",
    ];
    let icons = [
        Step::Except(Except {
            table: "icon_mapping",
            column: "page_url",
            partition: None,
            only: "",
            keep: bookmarked(),
        }),
        Step::Run(
            "icon_mapping",
            "DELETE FROM favicons WHERE id NOT IN (SELECT icon_id FROM icon_mapping WHERE icon_id IS NOT NULL)",
        ),
        Step::Run("icon_mapping", "DELETE FROM favicon_bitmaps WHERE icon_id NOT IN (SELECT id FROM favicons)"),
    ];
    let mut history = rows(profile, "History", Count::Of(&[("urls", "SELECT COUNT(*) FROM urls")]), main.to_vec());
    history.fields = Some(Fields { file: profile.join("Preferences"), branches: VISITED_SETTINGS });
    history.files = vec![
        named(profile, VISITED_FILES),
        named(&profile.join("Network"), VISITED_NETWORK),
        // Addresses and titles of all profiles together, for guessing what the user is after.
        // <https://github.com/chromium/chromium/blob/main/chrome/browser/segmentation_platform/ukm_database_client.cc>
        named(&data.join("segmentation_platform"), &["ukm_db*"]),
    ];
    history.files.extend(whole(profile, VISITED_FOLDERS));
    vec![
        history,
        side(profile, "Favicons", &icons),
        side(profile, "Top Sites", &empty!["top_sites"]),
        // What was typed into the address bar, and what the browser guesses from it
        side(profile, "Shortcuts", &empty!["omni_box_shortcuts"]),
        side(
            profile,
            "Network Action Predictor",
            &empty![
                "network_action_predictor",
                "resource_prefetch_predictor_host_redirect",
                "resource_prefetch_predictor_origin",
                "lcp_critical_path_predictor",
                "lcp_critical_path_predictor_initiator_origin",
            ],
        ),
        // Texts of visited pages for the search with AI
        side(profile, "HistoryEmbeddings", &empty!["passages", "embeddings"]),
        // Every site that was used, with the first and last time.
        // <https://github.com/chromium/chromium/blob/main/content/browser/btm/btm_database.cc>
        side(profile, "DIPS", &empty!["bounces", "popups"]),
        // Sites that want to hear about errors.
        // <https://github.com/chromium/chromium/blob/main/net/extras/sqlite/sqlite_persistent_reporting_and_nel_store.cc>
        side(
            profile,
            "Network/Reporting and NEL",
            &empty!["nel_policies", "reporting_endpoints", "reporting_endpoint_groups"],
        ),
        // Sites that asked for microphone and camera.
        // <https://github.com/chromium/chromium/blob/main/components/media_device_salt/media_device_salt_database.cc>
        side(profile, "MediaDeviceSalts", &empty!["media_device_salts"]),
        // Search fields of visited sites the browser noted by itself, not those the user has added or uses:
        // `RemoveAutoGeneratedForUrlsBetween` in
        // <https://github.com/chromium/chromium/blob/main/components/search_engines/template_url_service.cc>
        side(
            profile,
            "Web Data",
            &[Step::Run(
                "keywords.is_active",
                "DELETE FROM keywords WHERE safe_for_autoreplace = 1 AND is_active <> 1 AND prepopulate_id = 0 AND starter_pack_id = 0",
            )],
        ),
    ]
}

/// <https://github.com/chromium/chromium/blob/main/components/history/core/browser/download_database.cc>. The last
/// downloads are also in `DownloadMetadata`, for the check for malware.
pub(crate) fn chromium_downloads(profile: &Path) -> Vec<Rows> {
    let steps = empty!["downloads_url_chains", "downloads_slices", "edge_downloads", "downloads"];
    let count = Count::Of(&[("downloads", "SELECT COUNT(*) FROM downloads")]);
    vec![Rows { files: vec![named(profile, &["DownloadMetadata"])], ..rows(profile, "History", count, steps.to_vec()) }]
}

/// `Network/Cookies`, before version 96 `Cookies`. `top_frame_site_key` is the site a cookie is limited to. Keys that bind
/// a login to this computer are worth nothing without its cookies; with a list of sites they stay.
/// <https://github.com/chromium/chromium/blob/main/net/extras/sqlite/sqlite_persistent_cookie_store.cc>
pub(crate) fn chromium_cookies(profile: &Path, keep: &[String]) -> Vec<Rows> {
    let step = || {
        vec![Step::Except(Except {
            table: "cookies",
            column: "host_key",
            partition: Some("top_frame_site_key"),
            only: "",
            keep: Stay::Sites(keep.to_vec()),
        })]
    };
    let mut list = ["Network/Cookies", "Cookies"].map(|name| rows(profile, name, Count::Steps, step()));
    if keep.is_empty() {
        list[0].files.push(named(&profile.join("Network"), &["Device Bound Sessions*"]));
    }
    list.into()
}

/// Only what was typed. `addresses`, `credit_cards` and their relatives are what the user has saved, they stay.
/// `autocomplete` is the successor of `autofill`, both exist at the moment.
/// <https://github.com/chromium/chromium/blob/main/components/autofill/core/browser/webdata/autocomplete/autocomplete_table.cc>
pub(crate) fn chromium_forms(profile: &Path) -> Vec<Rows> {
    const COUNT: Count = Count::Of(&[
        ("autofill", "SELECT COUNT(*) FROM autofill"),
        ("autocomplete", "SELECT COUNT(*) FROM autocomplete"),
        ("autofill_edge_field_values", "SELECT COUNT(*) FROM autofill_edge_field_values"),
    ]);
    let steps = empty![
        "autofill",
        "autocomplete",
        "autofill_edge_extended",
        "autofill_edge_field_values",
        "autofill_edge_fieldid_cid_mapping",
        "autofill_edge_field_client_info",
    ];
    // The second one belongs to the account the browser is signed in with
    ["Web Data", "Account Web Data"].map(|name| rows(profile, name, COUNT, steps.to_vec())).into()
}

/// Pages without a visit, bookmark or keyword, and all that hangs on them. `foreign_count` counts bookmarks and
/// keywords; asking the bookmarks themselves as well costs nothing and protects them if it is ever wrong.
const FORGOTTEN: &[Step] = &[
    Step::Run(
        "moz_places",
        "DELETE FROM moz_places WHERE foreign_count = 0 AND id NOT IN (SELECT place_id FROM moz_historyvisits WHERE place_id IS NOT NULL)
         AND id NOT IN (SELECT fk FROM moz_bookmarks WHERE fk IS NOT NULL)",
    ),
    Step::Run("moz_annos", "DELETE FROM moz_annos WHERE place_id NOT IN (SELECT id FROM moz_places)"),
    Step::Run("moz_inputhistory", "DELETE FROM moz_inputhistory WHERE place_id NOT IN (SELECT id FROM moz_places)"),
    Step::Run(
        "moz_places.origin_id",
        "DELETE FROM moz_origins WHERE id NOT IN (SELECT origin_id FROM moz_places WHERE origin_id IS NOT NULL)",
    ),
    // Pale Moon, SeaMonkey and Basilisk still have the tables from before
    Step::Run(
        "moz_places.favicon_id",
        "DELETE FROM moz_favicons WHERE id NOT IN (SELECT favicon_id FROM moz_places WHERE favicon_id IS NOT NULL)",
    ),
    // Firefox does this with triggers that exist only in its own connection
    Step::Run(
        "moz_places",
        "UPDATE moz_places SET last_visit_date = (SELECT MAX(visit_date) FROM moz_historyvisits WHERE place_id = moz_places.id)",
    ),
    Step::Run("moz_places", "UPDATE moz_places SET visit_count = 0, typed = 0 WHERE last_visit_date IS NULL"),
    Step::Run("moz_places.recalc_frecency", "UPDATE moz_places SET recalc_frecency = 1"),
    Step::Run("moz_places.recalc_alt_frecency", "UPDATE moz_places SET recalc_alt_frecency = 1"),
    Step::Run("moz_origins.recalc_frecency", "UPDATE moz_origins SET recalc_frecency = 1"),
    Step::Run("moz_origins.recalc_alt_frecency", "UPDATE moz_origins SET recalc_alt_frecency = 1"),
];

/// The two notes a download leaves at its page.
const DOWNLOAD_NOTES: Step = Step::Run(
    "moz_anno_attributes",
    "DELETE FROM moz_annos WHERE anno_attribute_id IN (SELECT id FROM moz_anno_attributes WHERE name LIKE 'downloads/%')",
);

/// The same as Firefox does itself: `clear` in
/// <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/components/places/History.sys.mjs>
pub(crate) fn firefox_history(profile: &Path) -> Vec<Rows> {
    let places = || Bookmarks::Firefox(profile.join("places.sqlite"));
    let mut steps = empty![
        "moz_places_metadata",
        "moz_places_metadata_search_queries",
        "moz_newtab_shortcuts_interaction",
        "moz_historyvisits",
        "moz_inputhistory",
        "moz_hosts",
    ]
    .to_vec();
    steps.push(DOWNLOAD_NOTES);
    steps.extend_from_slice(FORGOTTEN);
    // Icons of pages that are not bookmarked. A site's own icon (`root`) belongs to no page, but to a host.
    let icons = [
        Step::Except(Except {
            table: "moz_pages_w_icons",
            column: "page_url",
            partition: None,
            only: "",
            keep: Stay::Bookmarked(places()),
        }),
        Step::Run(
            "moz_icons_to_pages",
            "DELETE FROM moz_icons_to_pages WHERE page_id NOT IN (SELECT id FROM moz_pages_w_icons)",
        ),
        Step::Run(
            "moz_icons",
            "DELETE FROM moz_icons WHERE root = 0 AND id NOT IN (SELECT icon_id FROM moz_icons_to_pages)",
        ),
        Step::Except(Except {
            table: "moz_icons",
            column: "icon_url",
            partition: None,
            only: "root <> 0 AND id NOT IN (SELECT icon_id FROM moz_icons_to_pages)",
            keep: Stay::BookmarkedHost(places()),
        }),
    ];
    const COUNT: Count = Count::Of(&[("moz_historyvisits", "SELECT COUNT(DISTINCT place_id) FROM moz_historyvisits")]);
    let mut history = rows(profile, "places.sqlite", COUNT, steps);
    // The meaning of visited pages for the search with AI (`PlacesSemanticHistoryDatabase.sys.mjs`), and which servers
    // also answer elsewhere (`AlternateServices.cpp`)
    history.files = vec![named(profile, &["places_semantic.sqlite*", "AlternateServices.*"])];
    vec![
        history,
        side(profile, "favicons.sqlite", &icons),
        // <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/components/antitracking/bouncetrackingprotection/BounceTrackingProtectionStorage.cpp>
        side(profile, "bounce-tracking-protection.sqlite", &empty!["sites"]),
        // Which trackers were blocked when.
        // <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/components/antitracking/TrackingDBService.sys.mjs>
        side(profile, "protections.sqlite", &empty!["events", "tracker_hosts"]),
        last_folders(profile),
    ]
}

/// The folder last used for downloads, noted for every site. Zoom and the like in the same table stay.
/// <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/mozapps/downloads/DownloadLastDir.sys.mjs>
fn last_folders(profile: &Path) -> Rows {
    const STEPS: &[Step] = &[
        Step::Run(
            "prefs.settingID",
            "DELETE FROM prefs WHERE settingID IN (SELECT id FROM settings WHERE name LIKE 'browser.download.lastDir%')",
        ),
        Step::Run(
            "prefs.groupID",
            "DELETE FROM groups WHERE id NOT IN (SELECT groupID FROM prefs WHERE groupID IS NOT NULL)",
        ),
    ];
    side(profile, "content-prefs.sqlite", STEPS)
}

/// Firefox has no list of its own: it shows the visits of the kind "download" (7).
/// <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/components/downloads/DownloadHistory.sys.mjs>
pub(crate) fn firefox_downloads(profile: &Path) -> Vec<Rows> {
    const COUNT: Count = Count::Of(&[(
        "moz_historyvisits",
        "SELECT COUNT(DISTINCT place_id) FROM moz_historyvisits WHERE visit_type = 7",
    )]);
    let mut steps =
        vec![Step::Run("moz_historyvisits", "DELETE FROM moz_historyvisits WHERE visit_type = 7"), DOWNLOAD_NOTES];
    steps.extend_from_slice(FORGOTTEN);
    vec![rows(profile, "places.sqlite", COUNT, steps), last_folders(profile)]
}

/// `originAttributes` holds the site a cookie is limited to.
/// <https://github.com/mozilla-firefox/firefox/blob/main/netwerk/cookie/CookiePersistentStorage.cpp>
pub(crate) fn firefox_cookies(profile: &Path, keep: &[String]) -> Vec<Rows> {
    let step = Step::Except(Except {
        table: "moz_cookies",
        column: "host",
        partition: Some("originAttributes"),
        only: "",
        keep: Stay::Sites(keep.to_vec()),
    });
    vec![rows(profile, "cookies.sqlite", Count::Steps, vec![step])]
}

/// <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/components/satchel/FormHistory.sys.mjs>. Saved
/// addresses and cards are in `autofill-profiles.json`, which stays.
pub(crate) fn firefox_forms(profile: &Path) -> Vec<Rows> {
    const COUNT: Count = Count::Of(&[("moz_formhistory", "SELECT COUNT(*) FROM moz_formhistory")]);
    let steps = empty!["moz_history_to_sources", "moz_sources", "moz_formhistory"];
    vec![rows(profile, "formhistory.sqlite", COUNT, steps.to_vec())]
}

/// Folders in Firefox's storage of the sites. It keeps account of their size in `storage.sqlite` and believes it as long as
/// `valid` is set. Taking that back, as Firefox does itself (`MarkCacheForRescan`), makes it look at the folders again at
/// the next start. <https://github.com/mozilla-firefox/firefox/blob/main/dom/quota/ActorsParent.cpp>
pub(crate) fn firefox_storage(profile: &Path, files: Vec<FileSet>) -> Rows {
    let recount = Step::Run("cache.valid", "UPDATE cache SET valid = 0 WHERE valid <> 0");
    Rows { files, ..rows(profile, "storage.sqlite", Count::Files, vec![recount]) }
}
