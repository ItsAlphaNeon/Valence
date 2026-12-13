//! Which copy of a YouTube video stays when the library has several (pure). Copies are the same
//! recording only if they run the same length: an edit cut from a rip keeps its tags, video id
//! included, and is a track of its own.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use valence_core::shared::sanitize::is_sync_conflict;

use super::ipc::RipDuplicateGroup;

/// Two copies within this many ms of each other are the same recording (the import dedupe rule).
pub const SAME_LENGTH_MS: u64 = 3000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RipCopy {
    pub video_id: String,
    pub rel_path: String,
    pub title: String,
    pub duration_ms: u64,
}

fn name_of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

static NUMBERED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" \(\d+\)\.[^.]+$").expect("static regex"));

/// The plainest name stays: not a conflict copy, not "Title (2)", then the shortest, then by path.
/// This goes by name alone, so every device picks the same copy.
fn preferred(a: &RipCopy, b: &RipCopy) -> std::cmp::Ordering {
    let rank = |c: &RipCopy| {
        let n = name_of(&c.rel_path);
        if is_sync_conflict(n) {
            2
        } else if NUMBERED.is_match(n) {
            1
        } else {
            0
        }
    };
    rank(a)
        .cmp(&rank(b))
        .then_with(|| a.rel_path.encode_utf16().count().cmp(&b.rel_path.encode_utf16().count()))
        .then_with(|| a.rel_path.encode_utf16().cmp(b.rel_path.encode_utf16()))
}

pub fn plan_duplicates(copies: &[RipCopy]) -> Vec<RipDuplicateGroup> {
    let mut by_video: BTreeMap<&str, Vec<&RipCopy>> = BTreeMap::new();
    let mut order: Vec<&str> = Vec::new();
    for c in copies {
        if !by_video.contains_key(c.video_id.as_str()) {
            order.push(&c.video_id);
        }
        by_video.entry(&c.video_id).or_default().push(c);
    }
    let mut groups = Vec::new();
    for vid in order {
        let mut all = by_video[vid].clone();
        all.sort_by_key(|c| c.duration_ms);
        let mut lengths: Vec<Vec<&RipCopy>> = Vec::new();
        for c in all {
            match lengths.last_mut() {
                Some(last) if c.duration_ms != 0 && last.last().is_some_and(|l| c.duration_ms - l.duration_ms <= SAME_LENGTH_MS) => {
                    last.push(c)
                }
                _ => lengths.push(vec![c]),
            }
        }
        for mut same in lengths {
            same.sort_by(|a, b| preferred(a, b));
            let keep = same[0];
            // Only conflict copies: the video isn't in the library proper, nothing to fall back on.
            if same.len() > 1 && !is_sync_conflict(name_of(&keep.rel_path)) {
                groups.push(RipDuplicateGroup {
                    video_id: vid.to_string(),
                    title: keep.title.clone(),
                    keep: keep.rel_path.clone(),
                    trash: same[1..].iter().map(|c| c.rel_path.clone()).collect(),
                });
            }
        }
    }
    groups.sort_by(|a, b| a.keep.encode_utf16().cmp(b.keep.encode_utf16()));
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(rel: &str, d: u64, v: &str) -> RipCopy {
        RipCopy { video_id: v.into(), rel_path: rel.into(), title: "T".into(), duration_ms: d }
    }
    fn c(rel: &str) -> RipCopy {
        copy(rel, 48_000, "v1")
    }

    #[test]
    fn keeps_the_plain_name() {
        assert_eq!(
            plan_duplicates(&[c("S/T (10).opus"), c("S/T (2).opus"), c("S/T.opus")]),
            vec![RipDuplicateGroup {
                video_id: "v1".into(),
                title: "T".into(),
                keep: "S/T.opus".into(),
                trash: vec!["S/T (2).opus".into(), "S/T (10).opus".into()]
            }]
        );
        assert_eq!(plan_duplicates(&[c("S/T.sync-conflict-20261105-123456-ABCDEFG.opus"), c("S/T (2).opus")])[0].keep, "S/T (2).opus");
        assert_eq!(plan_duplicates(&[c("S/T (2) (2).opus"), c("S/T (2).opus")])[0].keep, "S/T (2).opus");
    }

    #[test]
    fn leaves_singles_other_videos_and_edits_alone() {
        assert_eq!(plan_duplicates(&[copy("S/A.opus", 48_000, "a"), copy("S/B.opus", 48_000, "b")]), vec![]);
        assert_eq!(plan_duplicates(&[copy("S/T.opus", 48_000, "v1"), copy("S/T edit.opus", 20_000, "v1")]), vec![]);
        assert_eq!(
            plan_duplicates(&[
                copy("S/C.opus", 20_000, "v1"),
                copy("S/Long Title.opus", 48_000, "v1"),
                copy("S/Long Title (2).opus", 48_500, "v1")
            ]),
            vec![RipDuplicateGroup {
                video_id: "v1".into(),
                title: "T".into(),
                keep: "S/Long Title.opus".into(),
                trash: vec!["S/Long Title (2).opus".into()]
            }]
        );
        assert_eq!(plan_duplicates(&[copy("S/T.opus", 48_000, "v1"), copy("S/T (2).opus", 0, "v1")]), vec![]);
        assert_eq!(
            plan_duplicates(&[c("S/T.sync-conflict-20261105-123456-ABCDEFG.opus"), c("S/T.sync-conflict-20261105-123457-HIJKLMN.opus")]),
            vec![]
        );
    }
}
