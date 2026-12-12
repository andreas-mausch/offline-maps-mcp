use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

fn call(path: &std::path::Path, tool: &str, arguments: &str) -> String {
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
    writeln!(input, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#).unwrap();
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
    let response = call(path.as_ref(), "list_maps", "{}");
    assert!(response.contains("version 2, sections ["), "{response}");
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_michel() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF to the extracted map");
    let response = call(path.as_ref(), "search_pois", r#"{"query":"Michaelis"}"#);
    assert!(
        response.contains("St. Michaelis") && response.contains("53.54"),
        "{response}"
    );
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_cafes_near_michel() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF to the extracted map");
    let response = call(
        path.as_ref(),
        "nearby_pois",
        r#"{"lat":53.5484,"lon":9.9788,"radius_m":500,"subtype":"cafe"}"#,
    );
    assert!(
        response.contains(" m") && response.contains("53.54"),
        "{response}"
    );
}
