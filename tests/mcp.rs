use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_nearby_transit_borgweg() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF");
    let result = call(
        path.as_ref(),
        "nearby_transit",
        r#"{"lat":53.5928,"lon":10.0167,"radius_m":500,"filters":{"include":["subway"]},"limit":1}"#,
    );
    let hits = result["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{result}");
    assert_eq!(hits[0]["name"], "Borgweg (Stadtpark)");
    assert!(hits[0]["distance_m"].as_f64().unwrap() <= 500.0);
    let lines = hits[0]["lines"].as_array().unwrap();
    assert!(lines.iter().any(|line| {
        line["line"] == "U3"
            && line["direction"]
                .as_str()
                .is_some_and(|name| !name.is_empty())
            && line["terminates_here"] == false
    }));
    assert!(lines.iter().all(|line| line["mode"] == "subway"));

    let result = call(
        path.as_ref(),
        "nearby_transit",
        r#"{"lat":53.59733134361219,"lon":10.00880241394043,"radius_m":500}"#,
    );
    assert!(
        result["hits"].as_array().unwrap().iter().any(|hit| {
            hit["name"] == "Stadtpark (Planetarium)"
                && hit["lines"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|line| line["line"] == "179" && line["mode"] == "bus")
        }),
        "{result}"
    );
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_transit_planetarium_to_elbphilharmonie() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF");
    let response = route(
        path.as_ref(),
        r#"{"profile":"transit","start_lat":53.59733134361219,"start_lon":10.00880241394043,"end_lat":53.5413,"end_lon":9.9841,"include_geometry":true}"#,
    );
    assert_eq!(response["status"], "transit");
    assert_eq!(response["schedule_checked"], false);
    let options = response["itineraries"].as_array().unwrap();
    assert_eq!(options[0]["transfers"], 1);
    let transfer = options.iter().find(|i| i["transfers"] == 2).unwrap();
    let legs = transfer["legs"].as_array().unwrap();
    assert_eq!(
        legs.iter()
            .map(|l| l["mode"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["walk", "ride", "ride", "ride", "walk"]
    );
    assert_eq!(legs[1]["board"], "Stadtpark (Planetarium)");
    assert_eq!(legs[1]["line"], "179");
    assert_eq!(legs[2]["line"], "6");
    assert_eq!(legs[3]["line"], "607");
    assert!(
        transfer["walking_distance_m"].as_f64().unwrap()
            < options[0]["walking_distance_m"].as_f64().unwrap()
    );
    for pair in legs.windows(2) {
        assert_eq!(pair[0]["to"], pair[1]["from"]);
    }
    for leg in legs.iter().filter(|l| l["mode"] == "walk") {
        assert!(leg["distance_m"].as_f64().unwrap() > 0.0);
        assert!(!leg["geometry"].as_array().unwrap().is_empty());
    }
    assert_eq!(
        legs[0]["from"],
        rmcp::serde_json::json!([53.59733134361219, 10.00880241394043])
    );
    assert_eq!(legs[4]["to"], rmcp::serde_json::json!([53.5413, 9.9841]));
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_subway_filter() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF");
    let to_elbphilharmonie = |lat: f64, lon: f64| {
        route(
            path.as_ref(),
            &format!(
                r#"{{"profile":"transit","filters":{{"include":["subway"]}},"start_lat":{lat},"start_lon":{lon},"end_lat":53.5413,"end_lon":9.9841}}"#
            ),
        )
    };
    assert_eq!(
        to_elbphilharmonie(53.59733134361219, 10.00880241394043)["status"],
        "no_route"
    );
    let result = to_elbphilharmonie(53.5928, 10.0167);
    assert_eq!(result["status"], "transit");
    assert_eq!(result["itineraries"][0]["legs"][1]["line"], "U3");
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_transit_rejects_incomplete_itinerary() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF");
    let response = route(
        path.as_ref(),
        r#"{"profile":"transit","start_lat":53.5484,"start_lon":9.9788,"end_lat":53.49,"end_lon":9.9}"#,
    );
    assert_eq!(response["status"], "no_route", "{response}");
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_route() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF to the extracted map");
    let missing = route(
        path.as_ref(),
        r#"{"start_lat":0,"start_lon":0,"end_lat":1,"end_lon":1}"#,
    );
    assert_eq!(
        missing,
        rmcp::serde_json::json!({"profile":"car","status":"no_route"})
    );
    let response = route(
        path.as_ref(),
        r#"{"start_lat":53.5484,"start_lon":9.9788,"end_lat":53.5500,"end_lon":9.9900}"#,
    );
    assert_eq!(response["status"], "road");
    assert_eq!(response["profile"], "car");
    assert!(response.get("geometry").is_none());
    assert!(
        response["maneuvers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|step| step["street_name"] == "Englische Planke")
    );
    for profile in ["bicycle", "foot"] {
        let response = route(
            path.as_ref(),
            &format!(
                r#"{{"start_lat":53.5484,"start_lon":9.9788,"end_lat":53.5500,"end_lon":9.9900,"profile":"{profile}","include_geometry":true}}"#
            ),
        );
        assert_eq!(response["status"], "road", "{response}");
        assert_eq!(response["profile"], profile);
        assert_eq!(response["geometry"][0].as_array().unwrap().len(), 2);
    }
}

fn route(path: &std::path::Path, arguments: &str) -> rmcp::serde_json::Value {
    call(path, "route", arguments)
}

fn structured(line: String) -> rmcp::serde_json::Value {
    let response: rmcp::serde_json::Value = rmcp::serde_json::from_str(&line).unwrap();
    let result = &response["result"];
    assert_eq!(result["isError"], false, "{line}");
    let structured = &result["structuredContent"];
    assert!(structured.is_object(), "{line}");
    let fallback: rmcp::serde_json::Value =
        rmcp::serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(&fallback, structured);
    structured.clone()
}

fn call(path: &std::path::Path, tool: &str, arguments: &str) -> rmcp::serde_json::Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_offline-maps-mcp"))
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
    {
        writeln!(input, r#"{{"jsonrpc":"2.0","id":3,"method":"tools/list"}}"#).unwrap();
        line.clear();
        output.read_line(&mut line).unwrap();
        let response: rmcp::serde_json::Value = rmcp::serde_json::from_str(&line).unwrap();
        let route = response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == tool)
            .unwrap();
        assert!(route["outputSchema"].is_object(), "{route}");
    }
    writeln!(input, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#).unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    drop(input);
    assert!(child.wait().unwrap().success());
    structured(line)
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_inventory() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF to the extracted map");
    let response = call(path.as_ref(), "list_maps", "{}");
    assert!(response.get("route_types").is_none());
    assert!(response["maps"][0].get("routing_blocks").is_none());
    let details = call(path.as_ref(), "list_maps", r#"{"details":true}"#);
    let map = &details["maps"][0];
    assert_eq!(map["version"], 2);
    assert!(!map["sections"].as_array().unwrap().is_empty());
    assert!(map["routing_blocks"].as_u64().unwrap() > 0);
    assert!(map["routing_roads"].as_u64().unwrap() > 1000);
}

#[test]
fn inventory_does_not_decode_section_payloads() {
    let path = std::env::temp_dir().join(format!(
        "offline-maps-mcp-invalid-routing-{}.obf",
        std::process::id()
    ));
    // Valid OBF directory, with an invalid one-byte routing section (field 9).
    std::fs::write(&path, [8, 2, 78, 0, 0, 0, 1, 255, 128, 2, 2]).unwrap();
    let response = call(&path, "list_maps", "{}");
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        response["maps"][0]["sections"],
        rmcp::serde_json::json!([9])
    );
    assert!(response.get("route_types").is_none());
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_michel() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF to the extracted map");
    let response = call(path.as_ref(), "search_pois", r#"{"query":"Michaelis"}"#);
    assert!(
        response["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"].as_str().unwrap().contains("St. Michaelis")
                && (53.54..53.55).contains(&p["lat"].as_f64().unwrap())),
        "{response}"
    );
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_indexed_poi_name_search() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF");
    let result = call(path.as_ref(), "search_pois_by_name", r#"{"query":"Tibar"}"#);
    assert!(
        result["hits"].as_array().unwrap().iter().any(|hit| {
            hit["name"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("tibarg")
        }),
        "{result}"
    );
}

#[test]
#[ignore = "requires the local Hamburg standard map"]
fn hamburg_cafes_near_michel() {
    let path = std::env::var_os("HAMBURG_OBF").expect("set HAMBURG_OBF to the extracted map");
    let response = call(
        path.as_ref(),
        "nearby_pois",
        r#"{"lat":53.5484,"lon":9.9788,"radius_m":500,"subtypes":["cafe","restaurant"],"limit":100}"#,
    );
    let hits = response["hits"].as_array().unwrap();
    assert!(!hits.is_empty());
    let distances = hits
        .iter()
        .map(|p| p["distance_m"].as_f64().unwrap())
        .collect::<Vec<_>>();
    assert!(distances.is_sorted());
    assert!(distances.iter().all(|d| *d <= 500.0));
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
    let hit = forward["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|hit| hit["label"] == "Englische Planke 1")
        .unwrap_or_else(|| panic!("{forward}"));
    let (lat, lon) = (&hit["lat"], &hit["lon"]);
    let reverse = call(
        path.as_ref(),
        "reverse_geocode",
        &format!(r#"{{"lat":{lat},"lon":{lon},"radius_m":10}}"#),
    );
    assert_eq!(reverse["hit"]["label"], "Englische Planke 1");
    assert_eq!(reverse["hit"]["street"], "Englische Planke");
    assert_eq!(reverse["hit"]["house_number"], "1");
    assert_eq!(
        reverse["hit"]["obf_address_group"],
        hit["obf_address_group"]
    );
    assert!(reverse["hit"]["distance_m"].as_f64().unwrap() < 1.0);
    let missing = call(
        path.as_ref(),
        "reverse_geocode",
        r#"{"lat":0,"lon":0,"radius_m":10}"#,
    );
    assert_eq!(missing, rmcp::serde_json::json!({"hit":null}));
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
    let hit = &response["hit"];
    assert_eq!(hit["language"], "de");
    assert!(hit["name"].as_str().unwrap().contains("Michaelis"));
    assert!(hit["html"].as_str().unwrap().contains("<p"));
}
