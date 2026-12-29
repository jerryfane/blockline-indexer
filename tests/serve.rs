#![cfg(unix)]

use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Service(Child, PathBuf);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        fs::remove_dir_all(&self.1).unwrap();
    }
}

fn request(host: &str, method: &str, path: &str) -> (String, Vec<u8>) {
    let mut conn = TcpStream::connect(host).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    write!(conn,"{method} {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: https://game.test\r\nAccess-Control-Request-Private-Network: true\r\n\r\n").unwrap();
    let mut response = Vec::new();
    conn.read_to_end(&mut response).unwrap();
    let end = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    (
        String::from_utf8(response[..end].to_vec()).unwrap(),
        response.split_off(end),
    )
}

#[test]
fn serves_the_game_and_withdraws_stale_ownership() {
    let dir = std::env::temp_dir().join(format!("blockline-http-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    // Before activation there are no events to scan, but the node and index must still agree.
    let cli = dir.join("core");
    fs::write(&cli,r#"#!/bin/sh
[ "$1" = -signet ] || exit 1
height=105
if [ -f "$0.moved" ]; then height=106; fi
case "$2 $3" in
 'getblockhash 0') echo 00000008819873e925422c1ff0f99f7cc9bbb232af63a077a480a3633bee1ef6 ;;
 'getblockcount ')
    # Advance during the first sync. Require its checkpoint before serving the new tip.
    if [ "$height" = 106 ] && [ ! -f "$(dirname "$0")/index.json" ]; then exit 1; fi
    touch "$0.moved"; echo "$height" ;;
 'getblockhash 105'|'getblockhash 106') printf '%064d\n' "$3" ;;
 'getblockchaininfo ') printf '{"chain":"signet","blocks":%d,"headers":%d,"bestblockhash":"%064d","mediantime":%s,"initialblockdownload":false,"pruned":false}\n' "$height" "$height" "$height" "$(date +%s)" ;;
 'getindexinfo txindex') if [ -f "$0.behind" ]; then echo '{}'; else echo '{"txindex":{"synced":true,"best_block_height":106}}'; fi ;;
 *) exit 1 ;;
esac
"#).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_blockline-indexer"))
        .args(["serve", "rules-signet.json"])
        .arg(&dir)
        .args(["--port", "0", "--interval", "1", "--", "-signet"])
        .env("BITCOIN_CLI", &cli)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut service = Service(child, dir);
    let mut line = String::new();
    let mut stderr = BufReader::new(service.0.stderr.take().unwrap());
    stderr.read_line(&mut line).unwrap();
    // Losing the log reader must not leave the previous registry online.
    drop(stderr);
    let address = line
        .split_whitespace()
        .find_map(|s| s.strip_prefix("http://"))
        .unwrap_or_else(|| panic!("registry did not start: {line}"));
    assert!(address.starts_with("127.0.0.1:"));
    let path = "/r/blockline-signet";
    let until = |status: &str| {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let (header, bytes) = request(address, "GET", path);
            if header.starts_with(status) {
                return bytes;
            }
            assert!(Instant::now() < deadline, "expected {status}, got {header}");
            thread::sleep(Duration::from_millis(50));
        }
    };
    let world: Value = serde_json::from_slice(&until("HTTP/1.1 200")).unwrap();
    assert_eq!(world["height"], 106);
    assert_eq!(world["tip"], format!("{:064}", 106));
    assert!(world["checked"].is_u64() && world["titles"].is_array());
    let preflight = request(address, "OPTIONS", path).0;
    assert!(
        preflight.contains("Access-Control-Allow-Origin: *")
            && preflight.contains("Access-Control-Allow-Private-Network: true")
    );
    assert_eq!(
        request(address, "GET", "/r/blockline-plots").1,
        include_bytes!("../plots.bin").as_slice()
    );
    assert!(request(address, "GET", "/r/blockline-bitcoin")
        .0
        .contains("404 Not Found"));
    assert!(request(address, "POST", path)
        .0
        .contains("405 Method Not Allowed"));
    assert!(request(address, "HEAD", path).1.is_empty());
    fs::write(cli.with_extension("behind"), b"").unwrap();
    assert!(until("HTTP/1.1 503").is_empty());
    fs::remove_file(cli.with_extension("behind")).unwrap();
    let resumed: Value = serde_json::from_slice(&until("HTTP/1.1 200")).unwrap();
    assert!(resumed["checked"].as_u64() > world["checked"].as_u64());
}
