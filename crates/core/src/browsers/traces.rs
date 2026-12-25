//! What the databases of the browsers call their tables, and in which order rows go. The first entry of every list is
//! the database whose number the user sees.

use crate::finding::{Bookmarks, Count, Rows, Stay, Step};
use std::path::Path;

fn rows(profile: &Path, name: &str, count: Count, steps: Vec<Step>) -> Rows {
    // `Path::join` keeps the "/" on Windows, both work there
    let db = name.split('/').fold(profile.to_path_buf(), |folder, part| folder.join(part));
    Rows { db, count, steps, file: None }
}

/// All rows of these tables.
macro_rules! empty {
    ($($table:literal),+ $(,)?) => { [$(Step::Run($table, concat!("DELETE FROM \"", $table, "\""))),+] };
}

/// The same as "Delete browsing data" does: `HistoryBackend::DeleteAllHistory` in
/// <https://github.com/chromium/chromium/blob/main/components/history/core/browser/history_backend.cc>. Icons of
/// bookmarks stay. `journeys…` and `edge_…` are tables of Brave and Edge, other browsers do not have them.
pub(crate) fn chromium_history(profile: &Path) -> Vec<Rows> {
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
    let icons = vec![
        Step::Except { table: "icon_mapping", column: "page_url", partition: None, only: "", keep: bookmarked() },
        Step::Run(
            "icon_mapping",
            "DELETE FROM favicons WHERE id NOT IN (SELECT icon_id FROM icon_mapping WHERE icon_id IS NOT NULL)",
        ),
        Step::Run("icon_mapping", "DELETE FROM favicon_bitmaps WHERE icon_id NOT IN (SELECT id FROM favicons)"),
    ];
    let mut history = rows(profile, "History", Count::Of(&[("urls", "SELECT COUNT(*) FROM urls")]), main.to_vec());
    // Fingerprints of all visited pages, for colouring links. The browser makes a new one from the empty history.
    history.file = Some(profile.join("Visited Links"));
    let side = |name: &str, steps: Vec<Step>| rows(profile, name, Count::Of(&[]), steps);
    vec![
        history,
        side("Favicons", icons),
        side("Top Sites", empty!["top_sites"].to_vec()),
        // What was typed into the address bar, and what the browser guesses from it
        side("Shortcuts", empty!["omni_box_shortcuts"].to_vec()),
        side(
            "Network Action Predictor",
            empty![
                "network_action_predictor",
                "resource_prefetch_predictor_host_redirect",
                "resource_prefetch_predictor_origin",
                "lcp_critical_path_predictor",
                "lcp_critical_path_predictor_initiator_origin",
            ]
            .to_vec(),
        ),
        // Texts of visited pages for the search with AI
        side("HistoryEmbeddings", empty!["passages", "embeddings"].to_vec()),
    ]
}

/// <https://github.com/chromium/chromium/blob/main/components/history/core/browser/download_database.cc>
pub(crate) fn chromium_downloads(profile: &Path) -> Vec<Rows> {
    let steps = empty!["downloads_url_chains", "downloads_slices", "edge_downloads", "downloads"];
    vec![rows(profile, "History", Count::Of(&[("downloads", "SELECT COUNT(*) FROM downloads")]), steps.to_vec())]
}

/// `Network/Cookies`, before version 96 `Cookies`. `top_frame_site_key` is the site a cookie is limited to.
/// <https://github.com/chromium/chromium/blob/main/net/extras/sqlite/sqlite_persistent_cookie_store.cc>
pub(crate) fn chromium_cookies(profile: &Path, keep: &[String]) -> Vec<Rows> {
    let step = || {
        vec![Step::Except {
            table: "cookies",
            column: "host_key",
            partition: Some("top_frame_site_key"),
            only: "",
            keep: Stay::Sites(keep.to_vec()),
        }]
    };
    ["Network/Cookies", "Cookies"].map(|name| rows(profile, name, Count::Steps, step())).into()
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
    vec![rows(profile, "Web Data", COUNT, steps.to_vec())]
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
    let icons = vec![
        Step::Except {
            table: "moz_pages_w_icons",
            column: "page_url",
            partition: None,
            only: "",
            keep: Stay::Bookmarked(places()),
        },
        Step::Run(
            "moz_icons_to_pages",
            "DELETE FROM moz_icons_to_pages WHERE page_id NOT IN (SELECT id FROM moz_pages_w_icons)",
        ),
        Step::Run(
            "moz_icons",
            "DELETE FROM moz_icons WHERE root = 0 AND id NOT IN (SELECT icon_id FROM moz_icons_to_pages)",
        ),
        Step::Except {
            table: "moz_icons",
            column: "icon_url",
            partition: None,
            only: "root <> 0 AND id NOT IN (SELECT icon_id FROM moz_icons_to_pages)",
            keep: Stay::BookmarkedHost(places()),
        },
    ];
    const COUNT: Count = Count::Of(&[("moz_historyvisits", "SELECT COUNT(DISTINCT place_id) FROM moz_historyvisits")]);
    vec![rows(profile, "places.sqlite", COUNT, steps), rows(profile, "favicons.sqlite", Count::Of(&[]), icons)]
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
    vec![rows(profile, "places.sqlite", COUNT, steps)]
}

/// `originAttributes` holds the site a cookie is limited to.
/// <https://github.com/mozilla-firefox/firefox/blob/main/netwerk/cookie/CookiePersistentStorage.cpp>
pub(crate) fn firefox_cookies(profile: &Path, keep: &[String]) -> Vec<Rows> {
    let step = Step::Except {
        table: "moz_cookies",
        column: "host",
        partition: Some("originAttributes"),
        only: "",
        keep: Stay::Sites(keep.to_vec()),
    };
    vec![rows(profile, "cookies.sqlite", Count::Steps, vec![step])]
}

/// <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/components/satchel/FormHistory.sys.mjs>. Saved
/// addresses and cards are in `autofill-profiles.json`, which stays.
pub(crate) fn firefox_forms(profile: &Path) -> Vec<Rows> {
    const COUNT: Count = Count::Of(&[("moz_formhistory", "SELECT COUNT(*) FROM moz_formhistory")]);
    let steps = empty!["moz_history_to_sources", "moz_sources", "moz_formhistory"];
    vec![rows(profile, "formhistory.sqlite", COUNT, steps.to_vec())]
}
