use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_transit_with_multiple_transfers() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF");
    let response = call(
        path.as_ref(),
        "route",
        r#"{"profile":"transit","start_lat":53.5484,"start_lon":9.9788,"end_lat":53.49,"end_lon":10.04}"#,
    );
    assert!(response.matches("board at").count() >= 3, "{response}");
    assert!(response.contains("Goetjensorter Deich"), "{response}");
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_transit_with_one_transfer() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF");
    let response = call(
        path.as_ref(),
        "route",
        r#"{"profile":"transit","start_lat":53.5484,"start_lon":9.9788,"end_lat":53.49,"end_lon":9.9}"#,
    );
    assert!(response.contains("board at Michaeliskirche"), "{response}");
    assert_eq!(
        response.matches("Transfer to line").count(),
        1,
        "{response}"
    );
    assert!(
        response.contains("alight at Georg-Heyken-Straße"),
        "{response}"
    );
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_direct_transit() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF");
    let response = call(
        path.as_ref(),
        "route",
        r#"{"profile":"transit","start_lat":53.5484,"start_lon":9.9788,"end_lat":53.5528,"end_lon":10.0067}"#,
    );
    assert!(
        response.contains("board at") && response.contains("alight at"),
        "{response}"
    );
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_route() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF to the extracted map");
    let response = call(
        path.as_ref(),
        "route",
        r#"{"start_lat":53.5484,"start_lon":9.9788,"end_lat":53.5500,"end_lon":9.9900}"#,
    );
    assert!(response.contains("Experimental graph path:"), "{response}");
    assert!(response.contains("Directions (approximate):"), "{response}");
    assert!(response.contains("Englische Planke"), "{response}");
    for profile in ["bicycle", "foot"] {
        let response = call(
            path.as_ref(),
            "route",
            &format!(
                r#"{{"start_lat":53.5484,"start_lon":9.9788,"end_lat":53.5500,"end_lon":9.9900,"profile":"{profile}"}}"#
            ),
        );
        assert!(
            response.contains("Experimental graph path:"),
            "{profile}: {response}"
        );
    }
}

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
    let count = response
        .split_once("routing blocks ")
        .and_then(|(_, tail)| tail.split('"').next())
        .and_then(|n| n.parse::<usize>().ok());
    assert!(count.is_some_and(|n| n > 0), "{response}");
    let roads = response
        .split_once("routing roads ")
        .and_then(|(_, tail)| tail.split(',').next())
        .and_then(|n| n.parse::<usize>().ok());
    assert!(roads.is_some_and(|n| n > 1000), "{response}");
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

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_michel_address() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF to the extracted map");
    let forward = call(
        path.as_ref(),
        "search_addresses",
        r#"{"query":"Englische Planke 1"}"#,
    );
    let hit = forward
        .split(r"\n")
        .find_map(|line| {
            line.split_once("Englische Planke 1, ")
                .and_then(|(_, s)| s.split_once('('))
                .and_then(|(_, s)| s.split_once(')'))
        })
        .unwrap_or_else(|| panic!("{forward}"));
    let (lat, lon) = hit.0.split_once(", ").unwrap();
    let reverse = call(
        path.as_ref(),
        "reverse_geocode",
        &format!(r#"{{"lat":{lat},"lon":{lon},"radius_m":10}}"#),
    );
    assert!(reverse.contains("Englische Planke 1,"), "{reverse}");
}

#[test]
#[ignore = "requires the local Hamburg wiki map"]
fn hamburg_michel_wiki() {
    let path = std::env::var_os("HAMBURG_WIKI_OBF")
        .expect("set HAMBURG_WIKI_OBF to the extracted wiki map");
    let response = call(
        path.as_ref(),
        "search_wiki",
        r#"{"query":"Michaelis","language":"de"}"#,
    );
    assert!(
        response.contains("Michaelis") && response.contains("<p"),
        "{}",
        response.chars().take(500).collect::<String>()
    );
}
