//! Whose entries are in the LevelDB folders of Chromium: the short texts of the sites, their scripts for the background,
//! shown messages, and which folder of files belongs to whom. All of them hold data of extensions too, and that stays.

use super::sites::Sites;
use crate::finding::Store;
use std::collections::{BTreeMap, HashSet};

type Entries = BTreeMap<Vec<u8>, Vec<u8>>;

/// The text behind `start`, up to the first zero
fn after<'a>(key: &'a [u8], start: &str) -> Option<&'a str> {
    let rest = key.strip_prefix(start.as_bytes())?;
    str::from_utf8(rest.split(|byte| *byte == 0).next()?).ok()
}

/// What stays when the sites outside of `keep` go, and how many entries that costs.
pub(crate) fn split(store: Store, keep: &[String], all: Entries) -> (Entries, u64) {
    let before = all.len();
    let mut sites = Sites::new(keep);
    // <https://github.com/chromium/chromium/blob/main/components/services/storage/dom_storage/leveldb/local_storage_leveldb.cc>,
    // <https://github.com/chromium/chromium/blob/main/content/browser/notifications/notification_database.cc>,
    // <https://github.com/chromium/chromium/blob/main/storage/browser/file_system/sandbox_origin_database.cc>
    let starts: &[&str] = match store {
        Store::Texts => &["_", "META:", "METAACCESS:"],
        Store::Messages => &["DATA:", "RESOURCES:"],
        Store::Files => &["ORIGIN:"],
        Store::Downloads => return downloads(all),
        Store::Workers => return workers(&mut sites, all),
    };
    let owner = |key: &[u8]| starts.iter().find_map(|start| after(key, start).map(str::to_owned));
    let left: Entries = all.into_iter().filter(|(key, _)| !owner(key).is_some_and(|site| sites.goes(&site))).collect();
    let gone = before - left.len();
    (left, gone as u64)
}

/// `DOWNLOAD_DB` in
/// <https://github.com/chromium/chromium/blob/main/components/leveldb_proto/public/shared_proto_database_client_list.h>
fn downloads(all: Entries) -> (Entries, u64) {
    let before = all.len();
    let left: Entries = all.into_iter().filter(|(key, _)| !key.starts_with(b"21_")).collect();
    let gone = before - left.len();
    (left, gone as u64)
}

/// The scripts lie in a cache beside this database, under a number. Noted as `PRES`, Chromium deletes them itself.
/// <https://github.com/chromium/chromium/blob/main/components/services/storage/service_worker/service_worker_database.cc>
fn workers(sites: &mut Sites, all: Entries) -> (Entries, u64) {
    let (mut registrations, mut versions) = (HashSet::new(), HashSet::new());
    for (key, value) in &all {
        if after(key, "REG:").is_some_and(|site| sites.goes(site)) {
            registrations.extend(key.rsplit(|byte| *byte == 0).next().map(<[u8]>::to_vec));
            versions.extend(version(value).map(|version| version.to_string()));
        }
    }
    let of_registration = |id: &[u8]| registrations.contains(id);
    let (mut left, mut gone) = (Entries::new(), 0);
    for (key, value) in all {
        let script = after(&key, "RES:").filter(|version| versions.contains(*version)).is_some();
        let owner = ["INITDATA_UNIQUE_ORIGIN:", "SYNTHETIC_RESPONSE_HEADER:", "REG:"];
        let goes = script
            || owner.iter().any(|start| after(&key, start).is_some_and(|site| sites.goes(site)))
            || ["REGID_TO_ORIGIN:", "REG_USER_DATA:"]
                .iter()
                .any(|start| after(&key, start).is_some_and(|id| of_registration(id.as_bytes())))
            || key.starts_with(b"REG_HAS_USER_DATA:")
                && key.rsplit(|byte| *byte == 0).next().is_some_and(of_registration);
        if script && let Some(number) = key.rsplit(|byte| *byte == 0).next() {
            left.insert([b"PRES:", number].concat(), Vec::new());
        }
        if goes {
            gone += 1;
        } else {
            left.insert(key, value);
        }
    }
    (left, gone)
}

/// `version_id` (4) in `ServiceWorkerRegistrationData`, a message of Protocol Buffers
fn version(mut message: &[u8]) -> Option<u64> {
    loop {
        let tag = crate::sweep::varint(&mut message)?;
        let value = crate::sweep::varint(&mut message);
        match (tag >> 3, tag & 7) {
            (4, 0) => return value,
            (_, 0) => value.map(|_| ())?,
            // A text: its length was just read
            (_, 2) => message = message.get(usize::try_from(value?).ok()?..)?,
            _ => return None,
        }
    }
}

/// The folders in `File System` whose sites go. The names come from a file, so nothing but numbers is taken.
pub(crate) fn folders(keep: &[String], all: &Entries) -> Vec<String> {
    let mut sites = Sites::new(keep);
    let of_a_site = all.iter().filter(|(key, _)| after(key, "ORIGIN:").is_some_and(|site| sites.goes(site)));
    let name = of_a_site.filter_map(|(_, folder)| str::from_utf8(folder).ok());
    name.filter(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit())).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(list: &[(&str, &[u8])]) -> Entries {
        list.iter().map(|(key, value)| (key.as_bytes().to_vec(), value.to_vec())).collect()
    }

    fn left(store: Store, keep: &[&str], list: &[(&str, &[u8])]) -> Vec<String> {
        let keep: Vec<String> = keep.iter().map(|site| (*site).to_owned()).collect();
        split(store, &keep, entries(list)).0.into_keys().map(|key| String::from_utf8(key).unwrap()).collect()
    }

    #[test]
    fn texts_of_extensions_and_kept_sites_stay() {
        let all: &[(&str, &[u8])] = &[
            ("META:chrome-extension://abc", b""),
            ("META:https://example.com", b""),
            ("METAACCESS:https://other.org", b""),
            ("VERSION", b"1"),
            ("_chrome-extension://abc\0\u{1}wallet", b"x"),
            ("_https://chat.org/^0https://example.com\0\u{1}login", b"x"),
            ("_https://other.org\0\u{1}a", b"x"),
        ];
        let kept = left(Store::Texts, &["example.com"], all);
        assert_eq!(kept, [all[0].0, all[1].0, all[3].0, all[4].0, all[5].0]);
        assert_eq!(left(Store::Texts, &[], all), [all[0].0, all[3].0, all[4].0]);
    }

    #[test]
    fn a_worker_goes_with_all_that_belongs_to_it() {
        // Fields 1 (number), 2 (address) and 4 (version)
        let data = |version: u8| [&[8, 1, 18, 3], &b"abc"[..], &[32, version]].concat();
        let (site, extension) = (data(7), data(8));
        let all: &[(&str, &[u8])] = &[
            ("INITDATA_NEXT_RESOURCE_ID", b"9"),
            ("INITDATA_UNIQUE_ORIGIN:chrome-extension://abc/", b""),
            ("INITDATA_UNIQUE_ORIGIN:https://a.org/", b""),
            ("REG:chrome-extension://abc/\u{0}2", &extension),
            ("REG:https://a.org/\u{0}1", &site),
            ("REGID_TO_ORIGIN:1", b"https://a.org/"),
            ("REGID_TO_ORIGIN:2", b"chrome-extension://abc/"),
            ("REG_HAS_USER_DATA:push\u{0}1", b""),
            ("REG_USER_DATA:1\u{0}push", b"x"),
            ("RES:7\u{0}5", b"script"),
            ("RES:8\u{0}6", b"script"),
        ];
        let expected = [all[0].0, all[1].0, "PRES:5", all[3].0, all[6].0, all[10].0];
        assert_eq!(left(Store::Workers, &[], all), expected);
        assert_eq!(left(Store::Workers, &["a.org"], all).len(), all.len());
        assert_eq!(split(Store::Workers, &[], entries(all)).1, 6);
    }

    #[test]
    fn only_numbers_name_a_folder() {
        let all: &[(&str, &[u8])] = &[
            ("LAST_PATH", b"4"),
            ("ORIGIN:chrome-extension_abc_0", b"001"),
            ("ORIGIN:https_a.org_0", b"000"),
            ("ORIGIN:https_b.org_0", br"..\..\x"),
            ("ORIGIN:https_example.com_0", b"003"),
        ];
        assert_eq!(folders(&["example.com".to_owned()], &entries(all)), ["000"]);
        assert_eq!(left(Store::Files, &["example.com"], all), [all[0].0, all[1].0, all[4].0]);
    }
}
