//! Plain unified-diff data. Field names and snake_case enum tags are stable
//! so a desktop client can convert `naftx-protocol` types into these structs
//! with serde, without this crate depending on the protocol.

use serde::{Deserialize, Serialize};

/// A unified diff: one entry per file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    pub files: Vec<DiffFile>,
}

/// One file in a [`Diff`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: String,
    /// Set when [`FileStatus::Renamed`].
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

/// How the file changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// A `@@` hunk. `old_start` / `new_start` are 1-based header numbers, or `0`
/// when that side of the hunk is empty (a new or deleted file).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

/// One line inside a hunk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Explicit old-file number. `None` means "compute it from the hunk header".
    pub old_no: Option<u32>,
    /// Explicit new-file number. `None` means "compute it from the hunk header".
    pub new_no: Option<u32>,
    pub text: String,
}

/// A unified-diff line kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

/// Added and removed line counts for a file header.
pub fn line_counts(file: &DiffFile) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for hunk in &file.hunks {
        for line in &hunk.lines {
            match line.kind {
                LineKind::Added => added += 1,
                LineKind::Removed => removed += 1,
                LineKind::Context => {}
            }
        }
    }
    (added, removed)
}

/// Old and new line numbers for each line in `hunk`.
///
/// A line that already carries `old_no` or `new_no` keeps that pair. Other
/// lines are numbered from the hunk header: context advances both counters,
/// a removal only the old counter, an addition only the new one.
pub fn line_numbers(hunk: &Hunk) -> Vec<(Option<u32>, Option<u32>)> {
    let mut old = hunk.old_start;
    let mut new = hunk.new_start;
    hunk.lines
        .iter()
        .map(|line| {
            if line.old_no.is_some() || line.new_no.is_some() {
                return (line.old_no, line.new_no);
            }
            match line.kind {
                LineKind::Context => {
                    let pair = (Some(old), Some(new));
                    old = old.saturating_add(1);
                    new = new.saturating_add(1);
                    pair
                }
                LineKind::Removed => {
                    let pair = (Some(old), None);
                    old = old.saturating_add(1);
                    pair
                }
                LineKind::Added => {
                    let pair = (None, Some(new));
                    new = new.saturating_add(1);
                    pair
                }
            }
        })
        .collect()
}

/// The number shown in the gutter and reported on [`super::CommentOnLines`].
/// New-file numbers win so a review comment lands on the file as it will be;
/// a removal has only an old number.
pub fn display_number(old_no: Option<u32>, new_no: Option<u32>) -> Option<u32> {
    new_no.or(old_no)
}

/// A multi-file sample used by the example and by tests.
pub fn sample_diff() -> Diff {
    Diff {
        files: vec![
            DiffFile {
                path: "src/theme.rs".into(),
                old_path: None,
                status: FileStatus::Modified,
                binary: false,
                hunks: vec![Hunk {
                    old_start: 10,
                    old_lines: 4,
                    new_start: 10,
                    new_lines: 5,
                    lines: vec![
                        DiffLine {
                            kind: LineKind::Context,
                            old_no: None,
                            new_no: None,
                            text: "pub const BORDER: u32 = 0x1f1f28;".into(),
                        },
                        DiffLine {
                            kind: LineKind::Removed,
                            old_no: None,
                            new_no: None,
                            text: "pub const ACCENT: u32 = 0xff00aa;".into(),
                        },
                        DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: None,
                            text: "pub const ACCENT: u32 = 0xec4899;".into(),
                        },
                        DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: None,
                            text: "pub const ACCENT_HOVER: u32 = 0xf472b6;".into(),
                        },
                        DiffLine {
                            kind: LineKind::Context,
                            old_no: None,
                            new_no: None,
                            text: "pub const TEXT: u32 = 0xececf1;".into(),
                        },
                    ],
                }],
            },
            DiffFile {
                path: "src/new_widget.rs".into(),
                old_path: None,
                status: FileStatus::Added,
                binary: false,
                hunks: vec![Hunk {
                    old_start: 0,
                    old_lines: 0,
                    new_start: 1,
                    new_lines: 2,
                    lines: vec![
                        DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: None,
                            text: "pub struct Widget;".into(),
                        },
                        DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: None,
                            text: "impl Widget {}".into(),
                        },
                    ],
                }],
            },
            DiffFile {
                path: "assets/logo.bin".into(),
                old_path: Some("assets/mark.bin".into()),
                status: FileStatus::Renamed,
                binary: true,
                hunks: vec![],
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_a_mixed_hunk_from_the_header() {
        let hunk = &sample_diff().files[0].hunks[0];
        assert_eq!(
            line_numbers(hunk),
            vec![
                (Some(10), Some(10)),
                (Some(11), None),
                (None, Some(11)),
                (None, Some(12)),
                (Some(12), Some(13)),
            ]
        );
    }

    #[test]
    fn numbers_a_new_file_from_one() {
        let hunk = &sample_diff().files[1].hunks[0];
        assert_eq!(line_numbers(hunk), vec![(None, Some(1)), (None, Some(2))]);
    }

    #[test]
    fn explicit_numbers_win_over_the_header() {
        let hunk = Hunk {
            old_start: 1,
            old_lines: 1,
            new_start: 1,
            new_lines: 1,
            lines: vec![DiffLine {
                kind: LineKind::Context,
                old_no: Some(40),
                new_no: Some(40),
                text: "kept".into(),
            }],
        };
        assert_eq!(line_numbers(&hunk), vec![(Some(40), Some(40))]);
    }

    #[test]
    fn counts_and_json_shape_are_stable() {
        let file = &sample_diff().files[0];
        assert_eq!(line_counts(file), (2, 1));
        let json = serde_json::to_value(&sample_diff().files[2]).unwrap();
        assert_eq!(json["status"], "renamed");
        assert_eq!(json["binary"], true);
        assert_eq!(json["old_path"], "assets/mark.bin");
        assert_eq!(json["path"], "assets/logo.bin");
        let line = serde_json::to_value(&sample_diff().files[0].hunks[0].lines[1]).unwrap();
        assert_eq!(line["kind"], "removed");
        assert!(line["old_no"].is_null());
        assert_eq!(line["text"], "pub const ACCENT: u32 = 0xff00aa;");
    }
}
