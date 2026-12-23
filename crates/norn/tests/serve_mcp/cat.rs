//! `cat` over MCP: the decoded text is the file byte for byte in both
//! revisions, over HTTP and through the stdio bridge alike, up to the largest
//! document the host returns at its costliest spelling.
use sha2::{Digest, Sha256};

use super::*;

/// The most bytes `cat` returns, as its contract states it.
const CEILING: usize = 8 * 1024 * 1024;

fn sources() -> Vec<(&'static str, Vec<u8>)> {
    let unit = "\u{1}\"\\\r\n\u{65e5}\t\u{7f}\u{1f980}\0".as_bytes();
    let mut costly = unit.repeat(CEILING / unit.len());
    costly.resize(CEILING, b'.');
    vec![
        (
            "commented.md",
            b"---\n# why: kept by hand\nstatus:   draft   # trailing\n---\n\n# T\n".to_vec(),
        ),
        (
            "crlf.md",
            b"---\r\nstatus: draft\r\n---\r\n# T\r\n".to_vec(),
        ),
        ("open.md", b"no final newline".to_vec()),
        (
            "unicode.md",
            "\u{feff}caf\u{e9} cafe\u{301} \u{65e5}\u{672c} \u{1f980} \u{2028}\u{7}\0\u{1b}[31m\n"
                .as_bytes()
                .to_vec(),
        ),
        ("empty.md", Vec::new()),
        (
            "long.md",
            format!(
                "# Long\n\n{}",
                "caf\u{e9} \"quoted\" \\ end\n".repeat(9_000)
            )
            .into_bytes(),
        ),
        ("ceiling.md", costly),
    ]
}

/// The tool result's document, held to `bytes` in both of its channels.
fn assert_document(answer: &Value, path: &str, bytes: &[u8]) {
    let result = &answer["result"];
    assert!(result.get("isError").is_none(), "{path} was refused");
    let structured = &result["structuredContent"];
    let report = &structured["report"];
    assert!(
        report["text"].as_str().expect("a text").as_bytes() == bytes,
        "{path}: the decoded text is not the file"
    );
    assert_eq!(report["path"], path);
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(report["content_hash"], format!("sha256:{hex}"), "{path}");
    // The text block is the same JSON, for a client that reads only it.
    let block: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(block == *structured, "{path}: the two channels differ");
}

#[test]
fn the_decoded_text_is_the_file_over_http_and_the_stdio_bridge() {
    let (fixture, served, port, bearer) = host("serve-mcp-cat");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(&root).unwrap();
    for (path, bytes) in sources() {
        std::fs::write(root.join(path), bytes).unwrap();
    }
    std::fs::write(root.join("over.md"), vec![b'a'; CEILING + 1]).unwrap();
    std::fs::write(root.join("latin.md"), b"caf\xe9\n").unwrap();
    let mut client = Client::modern(port, &bearer);
    client.call(
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    );
    wait_for_ready(&mut client);

    let mut bridge = Bridge::start(&fixture, port);
    let negotiated = bridge.ask(&legacy_init(1));
    assert_eq!(negotiated["result"]["protocolVersion"], LEGACY);
    let arguments = |target: &str| json!({"vault": notes(), "target": target});
    for (index, (path, bytes)) in sources().into_iter().enumerate() {
        let id = 10 * (index as u64 + 1);
        for message in [
            call(id, "cat", arguments(path)),
            modern(
                id + 1,
                "tools/call",
                json!({"name": "cat", "arguments": arguments(path)}),
            ),
        ] {
            let bridged = bridge.ask(&message);
            assert_document(&bridged, path, &bytes);
            let http = direct(port, &bearer, message.to_string().as_bytes());
            assert_document(&http, path, &bytes);
        }
    }
    // What cannot be carried whole is refused in band, by both transports.
    for (target, kind) in [("over", "too_large"), ("latin", "not_utf8")] {
        let refused = same_as_direct(
            &mut bridge,
            port,
            &bearer,
            &call(900, "cat", arguments(target)),
        );
        let result = &refused["result"];
        assert_eq!(result["isError"], true, "{refused}");
        let error = &result["structuredContent"]["error"];
        assert_eq!(error["code"], "vault/source-refused");
        assert_eq!(error["detail"]["reason"]["kind"], kind);
    }
    bridge.close_stdin();
    assert_eq!(bridge.wait().code(), Some(0));
    assert_eq!(served.terminate().0.code(), Some(0));
}
