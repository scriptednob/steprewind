use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

const FILE_MB: i64 = 256;
const LIMIT_MB: i64 = 32;

const SCRIPT: &str = r#"free() {
  sync
  df -Pk . | awk 'NR == 2 { print $4 }'
}
{
  dd if=/dev/urandom of=big.bin bs=1048576 count=256 2>/dev/null
  free > before
}
free > after
echo changed >> big.bin
false
"#;

fn read_kb(path: &Path) -> i64 {
    fs::read_to_string(path).unwrap().trim().parse().unwrap()
}

#[test]
#[ignore = "needs STEPREWIND_CLONE_DIR on a volume with copy-on-write"]
fn snapshots_share_disk_space() {
    let root = env::var_os("STEPREWIND_CLONE_DIR").expect("STEPREWIND_CLONE_DIR is not set");
    let dir = tempfile::tempdir_in(root).unwrap();
    fs::write(dir.path().join("script.sh"), SCRIPT).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_steprewind"))
        .args(["run", "script.sh"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));

    let before = read_kb(&dir.path().join("before"));
    let after = read_kb(&dir.path().join("after"));
    let used_mb = (before - after) / 1024;
    println!("snapshot of a {FILE_MB} MB file used {used_mb} MB");
    assert!(used_mb < LIMIT_MB);
}
