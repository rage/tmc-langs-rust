use clap::Parser;
use serde_json::{Value, json};
use std::{fs::File, path::Path};
use tempfile::tempdir;
use tmc_langs::file_util;
use tmc_langs_cli::{app::Cli, run};

fn exercise() -> (tempfile::TempDir, std::path::PathBuf) {
    let temp = tempdir().unwrap();
    let root = temp.path().join("ex");
    file_util::write_to_file(b"x".repeat(10), root.join("setup.py")).unwrap();
    file_util::write_to_file(b"x".repeat(300), root.join("src/main.py")).unwrap();
    file_util::write_to_file(b"x".repeat(5000), root.join("venv/lib.py")).unwrap();
    (temp, root)
}

fn run_to_json(args: &[&str]) -> Value {
    let cli = Cli::parse_from(args);
    let output = match run(cli) {
        Ok(output) => output,
        Err(err) => *err.output,
    };
    serde_json::to_value(output).unwrap()
}

fn path_str(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn submission_size_outputs_a_tree() {
    let (_temp, root) = exercise();
    let output = run_to_json(&[
        "tmc-langs-cli",
        "submission-size",
        "--exercise-path",
        path_str(&root),
    ]);
    assert_eq!(output["result"], "executed-command");
    assert_eq!(output["data"]["output-data-kind"], "submission-size");
    assert_eq!(
        output["data"]["output-data"],
        json!({
            "limit_bytes": 1_000_000,
            "limit_source": "default",
            "total_bytes": 310,
            "file_count": 2,
            "over_limit": false,
            "archive_bytes": null,
            "root": {
                "name": "ex",
                "path": "",
                "kind": "dir",
                "bytes": 310,
                "file_count": 2,
                "children": [
                    {
                        "name": "src",
                        "path": "src",
                        "kind": "dir",
                        "bytes": 300,
                        "file_count": 1,
                        "children": [{
                            "name": "main.py",
                            "path": "src/main.py",
                            "kind": "file",
                            "bytes": 300,
                            "file_count": 1,
                            "children": []
                        }]
                    },
                    {
                        "name": "setup.py",
                        "path": "setup.py",
                        "kind": "file",
                        "bytes": 10,
                        "file_count": 1,
                        "children": []
                    }
                ]
            }
        })
    );
}

#[test]
fn submission_size_does_not_fail_over_the_limit() {
    let (_temp, root) = exercise();
    File::create(root.join("src/huge.py"))
        .unwrap()
        .set_len(1_500_000)
        .unwrap();
    let output = run_to_json(&[
        "tmc-langs-cli",
        "submission-size",
        "--exercise-path",
        path_str(&root),
    ]);
    assert_eq!(output["result"], "executed-command");
    assert_eq!(output["data"]["output-data"]["over_limit"], true);
}

#[test]
fn compress_project_over_the_limit_reports_sizes() {
    let (temp, root) = exercise();
    File::create(root.join("src/huge.py"))
        .unwrap()
        .set_len(1_500_000)
        .unwrap();
    let target = temp.path().join("out.zip");
    let output = run_to_json(&[
        "tmc-langs-cli",
        "compress-project",
        "--exercise-path",
        path_str(&root),
        "--output-path",
        path_str(&target),
    ]);
    assert_eq!(output["result"], "error");
    let data = &output["data"]["output-data"];
    assert_eq!(data["kind"], "submission-too-large");
    assert_eq!(data["limit_bytes"], 1_000_000);
    assert_eq!(data["actual_bytes"], 1_500_310);
    assert!(!target.exists());
}

#[test]
fn other_errors_carry_no_size_fields() {
    let temp = tempdir().unwrap();
    let output = run_to_json(&[
        "tmc-langs-cli",
        "compress-project",
        "--exercise-path",
        path_str(&temp.path().join("missing")),
        "--output-path",
        path_str(&temp.path().join("out.zip")),
    ]);
    let data = output["data"]["output-data"].as_object().unwrap();
    assert!(!data.contains_key("limit_bytes"));
    assert!(!data.contains_key("actual_bytes"));
}
