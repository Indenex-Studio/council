// Shared by local command-plan tests and the fake SSH integration test.
pub async fn replace_after_launch(mut child: tokio::process::Child, tmp: &std::path::Path, moved: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mut line = String::new();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(10), reader.read_line(&mut line)).await.unwrap().unwrap();
    assert_eq!(line, "ready\n");
    std::fs::rename(tmp, moved).unwrap();
    std::fs::create_dir(tmp).unwrap();
    std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o700)).unwrap();
    child.stdin.take().unwrap().write_all(b"continue\n").await.unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(std::fs::read_dir(tmp).unwrap().next().is_none());
    for role in ["worker", "child"] {
        for key in ["TMPDIR", "TMP", "TEMP"] {
            assert_eq!(std::fs::read_to_string(moved.join(format!("{role}-{key}"))).unwrap(), "ok");
        }
    }
}
