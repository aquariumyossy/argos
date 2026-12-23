//! Opt-in LAN remote sharing: longest matching registered folder wins.

use std::collections::HashSet;

use crate::db::FolderRow;
use crate::pathutil;

use super::SearchHit;

#[derive(Debug, Clone)]
pub struct RemoteShareFolder {
    pub id: i64,
    pub path: String,
    pub public_path: String,
}

#[derive(Debug, Clone, Default)]
pub struct RemoteShareSnapshot {
    pub folders: Vec<RemoteShareFolder>,
    pub shared_ids: HashSet<i64>,
}

impl RemoteShareSnapshot {
    pub fn from_folders(folders: &[FolderRow]) -> Self {
        let mut shared_ids = HashSet::new();
        let folders = folders
            .iter()
            .filter_map(|f| {
                let path = pathutil::simplify_windows_path(f.path.trim());
                if path.is_empty() {
                    return None;
                }
                if f.share_remote {
                    shared_ids.insert(f.id);
                }
                Some(RemoteShareFolder {
                    id: f.id,
                    path,
                    public_path: pathutil::simplify_windows_path(f.public_path.trim()),
                })
            })
            .collect();
        Self {
            folders,
            shared_ids,
        }
    }

    pub fn has_shared_folders(&self) -> bool {
        !self.shared_ids.is_empty()
    }

    pub fn path_is_shared(&self, path: &str) -> bool {
        path_is_remotely_shared(path, self)
    }

    pub fn filter_hits(&self, hits: Vec<SearchHit>) -> Vec<SearchHit> {
        filter_hits_by_share(hits, self)
    }
}

fn folder_public_root(folder: &RemoteShareFolder) -> String {
    let public = folder.public_path.trim();
    if public.is_empty() {
        folder.path.clone()
    } else {
        pathutil::simplify_windows_path(public)
    }
}

fn longest_matching_public_prefix_len(hit: &str, folders: &[RemoteShareFolder]) -> usize {
    folders
        .iter()
        .filter_map(|folder| {
            let public = folder_public_root(folder);
            if public.is_empty() || !pathutil::path_starts_with(hit, &public) {
                None
            } else {
                Some(public.len())
            }
        })
        .max()
        .unwrap_or(0)
}

fn equivalent_paths(hit: &str, folders: &[RemoteShareFolder]) -> Vec<String> {
    let hit = pathutil::simplify_windows_path(hit);
    if hit.is_empty() || crate::chatwork::uses_mail_index(&hit) {
        return Vec::new();
    }
    let longest_public = longest_matching_public_prefix_len(&hit, folders);
    let mut out = vec![hit.clone()];
    for folder in folders {
        if folder.path.is_empty() {
            continue;
        }
        let public = folder_public_root(folder);
        if public.is_empty() || public.eq_ignore_ascii_case(&folder.path) {
            continue;
        }
        if pathutil::path_starts_with(&hit, &public) {
            if longest_public > 0 && public.len() < longest_public {
                continue;
            }
            let rewritten = pathutil::rewrite_prefix(&hit, &public, &folder.path);
            if !out.iter().any(|p| p.eq_ignore_ascii_case(&rewritten)) {
                out.push(rewritten);
            }
        }
        if pathutil::path_starts_with(&hit, &folder.path) {
            let rewritten = pathutil::rewrite_prefix(&hit, &folder.path, &public);
            if !out.iter().any(|p| p.eq_ignore_ascii_case(&rewritten)) {
                out.push(rewritten);
            }
        }
    }
    out
}

fn folder_has_distinct_public(folder: &RemoteShareFolder) -> bool {
    let public = folder_public_root(folder);
    !public.is_empty() && !public.eq_ignore_ascii_case(&folder.path)
}

/// Mapped drive with a separate `public_path`, or a folder registered directly as UNC.
fn folder_public_axis_eligible(folder: &RemoteShareFolder) -> bool {
    if folder.path.is_empty() {
        return false;
    }
    let public = folder_public_root(folder);
    if public.is_empty() {
        return false;
    }
    folder_has_distinct_public(folder) || folder.path.starts_with(r"\\")
}

fn hit_in_public_namespace(hit: &str, folders: &[RemoteShareFolder]) -> bool {
    folders.iter().any(|folder| {
        folder_public_axis_eligible(folder)
            && pathutil::path_starts_with(hit, &folder_public_root(folder))
    })
}

fn best_public_owner_on_hit(hit: &str, folders: &[RemoteShareFolder]) -> Option<(usize, i64)> {
    let mut best: Option<(usize, i64)> = None;
    for folder in folders {
        if !folder_public_axis_eligible(folder) {
            continue;
        }
        let public = folder_public_root(folder);
        if !pathutil::path_starts_with(hit, &public) {
            continue;
        }
        let score = public.len();
        if best.is_none_or(|(len, _)| score > len) {
            best = Some((score, folder.id));
        }
    }
    best
}

fn best_local_owner(
    candidates: &[String],
    folders: &[RemoteShareFolder],
) -> Option<(usize, i64)> {
    let mut best: Option<(usize, i64)> = None;
    for folder in folders {
        if folder.path.is_empty() {
            continue;
        }
        let mut score = 0usize;
        for candidate in candidates {
            if pathutil::path_starts_with(candidate, &folder.path) {
                score = score.max(folder.path.len());
            }
        }
        if score == 0 {
            continue;
        }
        if best.is_none_or(|(len, _)| score > len) {
            best = Some((score, folder.id));
        }
    }
    best
}

fn local_folder_nested_under_public_owner(
    local_id: i64,
    public_owner_id: i64,
    folders: &[RemoteShareFolder],
) -> bool {
    let Some(local) = folders.iter().find(|f| f.id == local_id) else {
        return false;
    };
    let Some(owner) = folders.iter().find(|f| f.id == public_owner_id) else {
        return false;
    };
    pathutil::path_starts_with(&local.path, &owner.path)
        && !local.path.eq_ignore_ascii_case(&owner.path)
}

pub fn owning_folder_id(path: &str, snap: &RemoteShareSnapshot) -> Option<i64> {
    let hit = pathutil::simplify_windows_path(path);
    if hit.is_empty() {
        return None;
    }
    let eqs = equivalent_paths(path, &snap.folders);
    if eqs.is_empty() {
        return None;
    }
    let local_best = best_local_owner(&eqs, &snap.folders);
    if hit_in_public_namespace(&hit, &snap.folders) {
        let public_best = best_public_owner_on_hit(&hit, &snap.folders);
        return match (public_best, local_best) {
            (Some((_, pub_id)), Some((_, loc_id)))
                if local_folder_nested_under_public_owner(loc_id, pub_id, &snap.folders) =>
            {
                Some(loc_id)
            }
            (Some((_, pub_id)), _) => Some(pub_id),
            (None, Some((_, loc_id))) => Some(loc_id),
            (None, None) => None,
        };
    }
    local_best.map(|(_, id)| id)
}

/// Whether `path` may appear in a LAN remote response.
pub fn path_is_remotely_shared(path: &str, snap: &RemoteShareSnapshot) -> bool {
    if snap.shared_ids.is_empty() {
        return false;
    }
    if path.trim().is_empty() || crate::chatwork::uses_mail_index(path) {
        return false;
    }
    let Some(id) = owning_folder_id(path, snap) else {
        return false;
    };
    snap.shared_ids.contains(&id)
}

pub fn filter_hits_by_share(
    hits: Vec<SearchHit>,
    snap: &RemoteShareSnapshot,
) -> Vec<SearchHit> {
    hits.into_iter()
        .filter(|h| path_is_remotely_shared(&h.path, snap))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(folders: &[RemoteShareFolder], shared: &[i64]) -> RemoteShareSnapshot {
        RemoteShareSnapshot {
            folders: folders.to_vec(),
            shared_ids: shared.iter().copied().collect(),
        }
    }

    fn folder(id: i64, path: &str, public_path: &str) -> RemoteShareFolder {
        RemoteShareFolder {
            id,
            path: pathutil::simplify_windows_path(path),
            public_path: pathutil::simplify_windows_path(public_path),
        }
    }

    #[test]
    fn empty_share_set_denies_all() {
        let s = snap(&[folder(1, r"C:\Data", "")], &[]);
        assert!(!path_is_remotely_shared(r"C:\Data\a.txt", &s));
    }

    #[test]
    fn empty_path_is_not_shared() {
        let s = snap(&[folder(1, r"C:\Data", "")], &[1]);
        assert!(!path_is_remotely_shared("", &s));
        assert!(!path_is_remotely_shared("   ", &s));
    }

    #[test]
    fn empty_folder_path_does_not_allow_everything() {
        let s = snap(
            &[RemoteShareFolder {
                id: 1,
                path: String::new(),
                public_path: String::new(),
            }],
            &[1],
        );
        assert!(!path_is_remotely_shared(r"C:\secret\a.txt", &s));
    }

    #[test]
    fn shared_root_keeps_children_and_drops_outsiders() {
        let s = snap(&[folder(1, r"C:\Data", "")], &[1]);
        assert!(path_is_remotely_shared(r"C:\Data\a.txt", &s));
        assert!(path_is_remotely_shared(r"C:\Data", &s));
        assert!(!path_is_remotely_shared(r"C:\Other\a.txt", &s));
    }

    #[test]
    fn data_vs_data2_boundary() {
        let s = snap(&[folder(1, r"C:\Data", "")], &[1]);
        assert!(path_is_remotely_shared(r"C:\Data\file.txt", &s));
        assert!(!path_is_remotely_shared(r"C:\Data2\file.txt", &s));
    }

    #[test]
    fn nested_child_toggle_wins() {
        let s = snap(
            &[
                folder(1, r"C:\Work", ""),
                folder(2, r"C:\Work\secret", ""),
            ],
            &[1],
        );
        assert!(path_is_remotely_shared(r"C:\Work\open.txt", &s));
        assert!(!path_is_remotely_shared(r"C:\Work\secret\note.txt", &s));
    }

    #[test]
    fn unregistered_child_follows_parent_share() {
        let s = snap(&[folder(1, r"C:\Work", "")], &[1]);
        assert!(path_is_remotely_shared(r"C:\Work\secret\note.txt", &s));
    }

    #[test]
    fn public_and_local_paths_both_match() {
        let s = snap(&[folder(1, r"C:\Share", r"\\pc\share")], &[1]);
        assert!(path_is_remotely_shared(r"\\pc\share\a.txt", &s));
        assert!(path_is_remotely_shared(r"C:\Share\a.txt", &s));
    }

    #[test]
    fn unshared_local_child_wins_over_shared_parent_with_long_unc() {
        let s = snap(
            &[
                folder(1, r"C:\W", r"\\long\unc\share"),
                folder(2, r"C:\W\secret", ""),
            ],
            &[1],
        );
        assert!(!path_is_remotely_shared(r"C:\W\secret\note.txt", &s));
        assert!(!path_is_remotely_shared(
            r"\\long\unc\share\secret\note.txt",
            &s,
        ));
        assert!(path_is_remotely_shared(r"C:\W\open.txt", &s));
    }

    #[test]
    fn unshared_mapped_drive_child_wins_over_shared_root() {
        let s = snap(
            &[
                folder(1, r"Z:\", r"\\nas\share"),
                folder(2, r"Z:\Secret", ""),
            ],
            &[1],
        );
        assert!(!path_is_remotely_shared(r"Z:\Secret\payroll.txt", &s));
        assert!(path_is_remotely_shared(r"Z:\open.txt", &s));
    }

    #[test]
    fn shared_child_wins_over_unshared_parent_long_unc_on_hit() {
        let s = snap(
            &[
                folder(1, r"C:\Vault", r"\\nas\long"),
                folder(2, r"C:\Vault\published", r"\\nas\long\published"),
            ],
            &[2],
        );
        assert!(path_is_remotely_shared(
            r"\\nas\long\published\memo.txt",
            &s,
        ));
        assert!(!path_is_remotely_shared(r"\\nas\long\private\memo.txt", &s));
    }

    #[test]
    fn unc_registered_secret_not_leaked_via_shared_mapped_drive_root() {
        let s = snap(
            &[
                folder(1, r"Z:\", r"\\nas\share"),
                folder(2, r"\\nas\share\Secret", ""),
            ],
            &[1],
        );
        assert!(!path_is_remotely_shared(
            r"\\nas\share\Secret\payroll.txt",
            &s,
        ));
    }

    #[test]
    fn unc_registered_shared_subfolder_not_denied_by_unshared_mapped_drive() {
        let s = snap(
            &[
                folder(1, r"Z:\", r"\\nas\share"),
                folder(2, r"\\nas\share\published", ""),
            ],
            &[2],
        );
        assert!(path_is_remotely_shared(
            r"\\nas\share\published\doc.txt",
            &s,
        ));
    }

    #[test]
    fn unshared_child_wins_over_shared_parent_on_longer_public_prefix() {
        let s = snap(
            &[
                folder(1, r"C:\Users\team\SharedWork", r"\\nas\share"),
                folder(2, r"Z:\Secret", r"\\nas\share\Secret"),
            ],
            &[1],
        );
        assert!(!path_is_remotely_shared(
            r"\\nas\share\Secret\payroll.txt",
            &s,
        ));
        assert!(path_is_remotely_shared(r"\\nas\share\open.txt", &s));
    }

    #[test]
    fn nested_child_owns_unc_hit_via_parent_rewrite() {
        let s = snap(
            &[
                folder(1, r"C:\Work", r"\\pc\work"),
                folder(2, r"C:\Work\secret", ""),
            ],
            &[1],
        );
        assert!(path_is_remotely_shared(r"\\pc\work\open.txt", &s));
        assert!(!path_is_remotely_shared(r"\\pc\work\secret\note.txt", &s));
    }

    #[test]
    fn unknown_path_is_denied() {
        let s = snap(&[folder(1, r"C:\Data", "")], &[1]);
        assert!(!path_is_remotely_shared(r"D:\elsewhere\a.txt", &s));
    }

    #[test]
    fn outlook_paths_are_never_shared() {
        let s = snap(&[folder(1, r"C:\Data", "")], &[1]);
        assert!(!path_is_remotely_shared("outlook:store/entry", &s));
        assert!(!path_is_remotely_shared("chatwork:1/2", &s));
    }

    #[test]
    fn from_folders_ignores_stale_share_without_row() {
        let folders = vec![FolderRow {
            id: 3,
            path: r"C:\Docs".into(),
            public_path: String::new(),
            enabled: true,
            indexed_count: 0,
            exists: true,
            share_remote: true,
            index_status: String::new(),
            index_updated_at: None,
            index_busy: false,
        }];
        let s = RemoteShareSnapshot::from_folders(&folders);
        assert!(s.shared_ids.contains(&3));
        assert!(!s.shared_ids.contains(&99));
    }

    #[test]
    fn filter_hits_drops_unshared() {
        let s = snap(&[folder(1, r"C:\Data", "")], &[1]);
        let hits = vec![
            SearchHit {
                id: "1".into(),
                title: "a".into(),
                snippet: String::new(),
                path: r"C:\Data\a.txt".into(),
                page: None,
                chunk_id: None,
                score: 1.0,
                source: "local".into(),
                preview_text: String::new(),
                highlight_terms: vec![],
                match_count: 1,
                paragraphs: vec![],
                unit_label: String::new(),
                mail_from: String::new(),
                mail_date: String::new(),
                mail_conversation_id: String::new(),
                mail_folder: String::new(),
                doc_kind: "file".into(),
            },
            SearchHit {
                id: "2".into(),
                title: "b".into(),
                snippet: String::new(),
                path: r"C:\Other\b.txt".into(),
                page: None,
                chunk_id: None,
                score: 1.0,
                source: "local".into(),
                preview_text: String::new(),
                highlight_terms: vec![],
                match_count: 1,
                paragraphs: vec![],
                unit_label: String::new(),
                mail_from: String::new(),
                mail_date: String::new(),
                mail_conversation_id: String::new(),
                mail_folder: String::new(),
                doc_kind: "file".into(),
            },
        ];
        let kept = filter_hits_by_share(hits, &s);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].path, r"C:\Data\a.txt");
    }
}
