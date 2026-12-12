use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

fn inventory(path: &std::path::Path) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_geo-osm-obf-mcp"))
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    writeln!(input, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-03-26","capabilities":{{}},"clientInfo":{{"name":"test","version":"1"}}}}}}"#).unwrap();
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert!(line.contains("serverInfo"), "{line}");
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    writeln!(input, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"list_maps","arguments":{{}}}}}}"#).unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    drop(input);
    assert!(child.wait().unwrap().success());
    line
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_inventory() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF to the extracted map");
    let response = inventory(path.as_ref());
    assert!(response.contains("version 2, sections ["), "{response}");
}
