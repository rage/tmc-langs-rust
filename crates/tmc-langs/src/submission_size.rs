//! Reports what a submission of an exercise would weigh, as a tree for visualization.

use crate::error::LangsError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};
use tmc_langs_framework::TmcProjectYml;
use tmc_langs_plugins::{compression::student_file_entries, get_student_file_policy};

/// Where a submission size limit comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum SubmissionSizeLimitSource {
    /// The built-in limit.
    Default,
    /// `submission_size_limit_mb` in the exercise's `.tmcproject.yml`.
    TmcprojectYml,
}

/// Whether a [`SubmissionSizeNode`] is a file or a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum SubmissionSizeNodeKind {
    File,
    Dir,
}

/// A file or directory of the submitted files, with the total size of everything under it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct SubmissionSizeNode {
    pub name: String,
    /// Relative to the exercise root with `/` separators; empty for the root.
    pub path: String,
    pub kind: SubmissionSizeNodeKind,
    /// A directory's is the sum over the submitted files under it.
    pub bytes: u64,
    /// Submitted files under this node; 1 for a file.
    pub file_count: u64,
    /// Largest first, ties by name. Empty for files.
    pub children: Vec<SubmissionSizeNode>,
}

/// What submitting an exercise would send, measured the way the submission size limit is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub struct SubmissionSize {
    /// The limit on `total_bytes`, in decimal megabytes times 1,000,000.
    pub limit_bytes: u64,
    pub limit_source: SubmissionSizeLimitSource,
    /// Raw size of the submitted files, which is what the limit applies to.
    pub total_bytes: u64,
    pub file_count: u64,
    pub over_limit: bool,
    /// Size of the compressed archive; not computed yet.
    pub archive_bytes: Option<u64>,
    pub root: SubmissionSizeNode,
}

/// Measures the files that submitting the exercise at `exercise_path` would send. Reads file
/// metadata only, never file contents.
pub fn submission_size(exercise_path: &Path) -> Result<SubmissionSize, LangsError> {
    let tmc_project_yml = TmcProjectYml::load_or_default(exercise_path)?;
    let limit_source = if tmc_project_yml.submission_size_limit_mb.is_some() {
        SubmissionSizeLimitSource::TmcprojectYml
    } else {
        SubmissionSizeLimitSource::Default
    };
    let limit_bytes = u64::from(tmc_project_yml.get_submission_size_limit_mb()) * 1000 * 1000;

    let policy = get_student_file_policy(exercise_path)?;
    let mut builder = TreeBuilder::default();
    for entry in student_file_entries(policy.as_ref(), exercise_path) {
        if entry.is_dir {
            continue;
        }
        let components: Vec<String> = entry
            .relative_path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        builder.insert(&components, entry.size_bytes);
    }

    let root_name = exercise_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let root = builder.finish(root_name, String::new());
    Ok(SubmissionSize {
        limit_bytes,
        limit_source,
        total_bytes: root.bytes,
        file_count: root.file_count,
        over_limit: root.bytes > limit_bytes,
        archive_bytes: None,
        root,
    })
}

#[derive(Default)]
struct TreeBuilder {
    bytes: u64,
    file_count: u64,
    children: BTreeMap<String, TreeBuilder>,
    is_file: bool,
}

impl TreeBuilder {
    fn insert(&mut self, components: &[String], size_bytes: u64) {
        self.bytes += size_bytes;
        self.file_count += 1;
        match components.split_first() {
            None => self.is_file = true,
            Some((first, rest)) => self
                .children
                .entry(first.clone())
                .or_default()
                .insert(rest, size_bytes),
        }
    }

    fn finish(self, name: String, path: String) -> SubmissionSizeNode {
        let mut children: Vec<SubmissionSizeNode> = self
            .children
            .into_iter()
            .map(|(child_name, child)| {
                let child_path = if path.is_empty() {
                    child_name.clone()
                } else {
                    format!("{path}/{child_name}")
                };
                child.finish(child_name, child_path)
            })
            .collect();
        // BTreeMap order is by name, and the sort is stable
        children.sort_by_key(|c| std::cmp::Reverse(c.bytes));
        SubmissionSizeNode {
            name,
            path,
            kind: if self.is_file {
                SubmissionSizeNodeKind::File
            } else {
                SubmissionSizeNodeKind::Dir
            },
            bytes: self.bytes,
            file_count: self.file_count,
            children,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod test {
    use super::*;
    use crate::{Compression, TmcError};
    use std::{collections::BTreeSet, fs::File, io::Cursor};
    use tempfile::{TempDir, tempdir};
    use tmc_langs_util::file_util;
    use zip::ZipArchive;

    fn write(root: &Path, relative: &str, bytes: usize) {
        file_util::write_to_file(vec![b'x'; bytes], root.join(relative)).unwrap();
    }

    fn python_exercise(tmc_project_yml: &str) -> (TempDir, std::path::PathBuf) {
        let temp = tempdir().unwrap();
        let root = temp.path().join("ex");
        write(&root, "setup.py", 10);
        write(&root, "src/main.py", 100);
        write(&root, "src/sub/util.py", 50);
        write(&root, "notes.txt", 7);
        write(&root, "venv/lib.py", 999);
        write(&root, "test/test_x.py", 999);
        write(&root, "tmc/__main__.py", 999);
        write(&root, "skipme/a.py", 999);
        write(&root, "skipme/.tmcnosubmit", 0);
        write(&root, "data/big.csv", 3000);
        write(&root, "data/small.csv", 10);
        write(&root, ".tmcproject.yml", 0);
        file_util::write_to_file(tmc_project_yml.as_bytes(), root.join(".tmcproject.yml")).unwrap();
        (temp, root)
    }

    const EXTRA_DATA: &str = "extra_student_files:\n  - data\n";

    fn files(node: &SubmissionSizeNode, out: &mut BTreeSet<String>) {
        if node.kind == SubmissionSizeNodeKind::File {
            out.insert(node.path.clone());
        }
        for child in &node.children {
            files(child, out);
        }
    }

    #[test]
    fn sums_sizes_and_sorts_largest_first() {
        let (_temp, root) = python_exercise(EXTRA_DATA);
        let size = submission_size(&root).unwrap();

        assert_eq!(size.total_bytes, 10 + 100 + 50 + 3000 + 10);
        assert_eq!(size.file_count, 5);
        assert_eq!(size.archive_bytes, None);
        assert_eq!(size.root.name, "ex");
        assert_eq!(size.root.path, "");
        assert_eq!(size.root.kind, SubmissionSizeNodeKind::Dir);
        assert_eq!(size.root.bytes, size.total_bytes);

        let top: Vec<_> = size
            .root
            .children
            .iter()
            .map(|c| (c.path.as_str(), c.bytes, c.file_count))
            .collect();
        assert_eq!(
            top,
            [("data", 3010, 2), ("src", 150, 2), ("setup.py", 10, 1)]
        );
        let data = &size.root.children[0];
        assert_eq!(data.children[0].path, "data/big.csv");
        assert_eq!(data.children[0].kind, SubmissionSizeNodeKind::File);
        assert!(data.children[0].children.is_empty());
        assert_eq!(size.root.children[1].children[0].path, "src/main.py");
        assert_eq!(size.root.children[1].children[1].path, "src/sub");
        assert_eq!(
            size.root.children[1].children[1].children[0].path,
            "src/sub/util.py"
        );
    }

    #[test]
    fn reports_default_limit() {
        let (_temp, root) = python_exercise("");
        let size = submission_size(&root).unwrap();
        assert_eq!(size.limit_bytes, 1_000_000);
        assert_eq!(size.limit_source, SubmissionSizeLimitSource::Default);
        assert!(!size.over_limit);
    }

    #[test]
    fn reports_limit_from_tmcproject_yml() {
        let (_temp, root) = python_exercise("submission_size_limit_mb: 3\n");
        let size = submission_size(&root).unwrap();
        assert_eq!(size.limit_bytes, 3_000_000);
        assert_eq!(size.limit_source, SubmissionSizeLimitSource::TmcprojectYml);
    }

    #[test]
    fn flags_only_sizes_above_the_limit() {
        let (_temp, root) = python_exercise("");
        let big = File::create(root.join("src/huge.py")).unwrap();
        // 160 bytes of other files, so this lands exactly on the limit
        big.set_len(1_000_000 - 160).unwrap();
        assert!(!submission_size(&root).unwrap().over_limit);
        write(&root, "src/one_more.py", 1);
        let size = submission_size(&root).unwrap();
        assert_eq!(size.total_bytes, 1_000_001);
        assert!(size.over_limit);
    }

    #[test]
    fn lists_exactly_what_the_archive_contains() {
        let (_temp, root) = python_exercise(EXTRA_DATA);
        let size = submission_size(&root).unwrap();
        let mut listed = BTreeSet::new();
        files(&size.root, &mut listed);

        let limit = TmcProjectYml::load_or_default(&root)
            .unwrap()
            .get_submission_size_limit_mb();
        let (bytes, _) =
            tmc_langs_plugins::compress_project(&root, Compression::Zip, true, false, false, limit)
                .unwrap();
        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let packed: BTreeSet<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().to_string())
            .filter(|name| !name.ends_with('/'))
            .map(|name| name.strip_prefix("ex/").unwrap().to_string())
            .collect();

        assert_eq!(listed, packed);
        let expected: BTreeSet<String> = [
            "setup.py",
            "src/main.py",
            "src/sub/util.py",
            "data/big.csv",
            "data/small.csv",
        ]
        .map(String::from)
        .into();
        assert_eq!(listed, expected);
    }

    #[test]
    fn packing_over_the_limit_reports_the_full_size() {
        let (_temp, root) = python_exercise("");
        File::create(root.join("src/huge.py"))
            .unwrap()
            .set_len(2_500_000)
            .unwrap();
        let err =
            tmc_langs_plugins::compress_project(&root, Compression::Zip, true, false, false, 1)
                .unwrap_err();
        match err {
            tmc_langs_plugins::PluginError::Tmc(TmcError::ArchiveSizeLimitExceeded {
                limit,
                actual_bytes,
            }) => {
                assert_eq!(limit, 1);
                assert_eq!(actual_bytes, 2_500_000 + 10 + 100 + 50);
            }
            other => panic!("unexpected error {other:?}"),
        }
    }
}
