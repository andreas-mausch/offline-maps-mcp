# geo-osm-obf-mcp

**This is an experiment, not a production navigation system.**

## Goal

This project explores how much an MCP client can do with local OsmAnd
`.obf` files alone: find addresses and nearby places, look up addresses
from coordinates, read Wikipedia articles, and plan routes. The server
is written in Rust, communicates over stdio, and does not need network
access or an external maps API at runtime.

## Current status

- Map inventory, address search, reverse geocoding, POI and radius
  searches, and Wikipedia lookup work with the Hamburg OBF files.
  Article text requires the separate wiki map.
- One `route` tool supports `car`, `bicycle`, `foot`, and `transit`.
  Road routing uses basic access rules and does not enforce turn
  restrictions. Do not rely on it for navigation.
- Transit routing finds direct trips and trips with multiple transfers
  from the mapped stop sequences. It does not check service times or
  verify walking paths between stops. GTFS import is not implemented.

The server has been exercised through OpenCode with the Hamburg maps.
Hamburg is the integration test case, not a guarantee of coverage or
correctness for other regions.

## Run with a local map

Download and extract the [Hamburg standard map from OsmAnd](https://download.osmand.net/download.php?standard=yes&file=Germany_hamburg_europe_2.obf.zip).
The server and tests then use only the local map. `cargo --offline`
requires the Rust dependencies to be available locally.

```sh
cargo build --release --locked --offline
```

Start the MCP server directly from the repository root:

```sh
./target/release/geo-osm-obf-mcp /absolute/path/Germany_hamburg_europe_2.obf
```

Pass the optional wiki OBF as a second argument to enable article lookup.
The process speaks MCP over standard input and output. If you launch it
in a terminal, it waits for an MCP client handshake rather than
displaying an interactive prompt. It does not open a network port.

For normal use, configure your MCP client to launch the process for you.
For example, from the OpenCode project where you want to use it:

```sh
opencode mcp add geo-osm -- /absolute/path/to/geo-osm-obf-mcp/target/release/geo-osm-obf-mcp \
  /absolute/path/Germany_hamburg_europe_2.obf
opencode mcp list
```

Call `list_maps` to check which files loaded. The creation time comes from
the OBF header, not the filesystem, and does not guarantee data freshness.

## MCP tool reference

All seven tools advertise an `outputSchema` and return `structuredContent`.
The text block contains the same data serialized as JSON for clients that
only read text blocks. The local transport remains MCP over stdio.

- `list_maps`: `maps` contains map metadata and coverage counts.
- `search_addresses`, `search_pois`, and `nearby_pois`: `hits` is an
  array, empty when there are no matches. Nearby hits include `distance_m`.
- `reverse_geocode`: `hit` is an address with `distance_m`, or `null`.
- `search_wiki`: `hit` contains `name`, `language`, and `html`, or is `null`.
- `route`: see the road, transit, and no-route results below.

| Tool                | Required arguments                             | Optional arguments |
| ------------------- | ---------------------------------------------- | ------------------ |
| `list_maps`         | None (`{}`)                                    | None               |
| `search_addresses`  | `query` (street and house number)              | None               |
| `reverse_geocode`   | `lat`, `lon`, `radius_m`                        | None               |
| `search_pois`       | `query` (name or exact subtype)                 | None               |
| `nearby_pois`       | `lat`, `lon`, `radius_m`, `subtype`              | None               |
| `search_wiki`       | `query` (place name), `language` (e.g. `de`)    | None               |
| `route`             | `start_lat`, `start_lon`, `end_lat`, `end_lon`  | `profile`, `include_geometry` |

- Coordinates are numbers in decimal degrees: latitude from −90 to 90,
  longitude from −180 to 180 (inclusive).
- `radius_m` is a positive number in metres. Route distances and transit
  transfer gaps are also reported in metres.
- `query`, `subtype`, and `language` are strings. Use an OBF subtype such
  as `cafe` for `subtype`.
- `profile` defaults to `car`. The accepted values are `car`, `bicycle`,
  `foot`, and `transit`.

## Hamburg examples

Use `search_pois` with `{"query":"Michaelis"}` to find St. Michael's
Church (the Michel). To find cafés within 500 metres, call `nearby_pois`
with `{"lat":53.5484,"lon":9.9788,"radius_m":500,"subtype":"cafe"}`.

Use `search_addresses` with `{"query":"Englische Planke 1"}` to find
the Michel's mapped address. Forward address lookup uses street
references from the native OBF name index. Use the start of a street
word, not an arbitrary substring inside it. Maps without a name index
do not contribute forward address results. Pass the returned coordinates and a
`radius_m` to `reverse_geocode` to find the nearest mapped building
address. This does not interpolate house numbers or estimate addresses
from road geometry.

For offline articles, download and extract the [Hamburg wiki map](https://download.osmand.net/download.php?wiki=yes&file=Germany_hamburg_europe_2.wiki.obf.zip).
Pass it as an additional server argument. Call `search_wiki` with
`{"query":"Michaelis","language":"de"}` to read the article HTML
stored in that map. The server does not fetch linked images or pages.

`route` finds the shortest road graph path between mapped
vertices within 100 metres of the supplied endpoints. For example,
from the Michel towards a nearby road west of Hamburg City Hall:

```json
{"start_lat":53.5484,"start_lon":9.9788,"end_lat":53.5500,"end_lon":9.9900}
```

The optional `profile` is `car` (default), `bicycle`, or `foot`.
The tool advertises an `outputSchema` and returns `structuredContent`,
with the same JSON in a text block for older clients. Every result has
`profile` and `status`: `road`, `transit`, or `no_route`.

Road results include `distance_m` and `maneuvers`. Each maneuver has an
`action`, `distance_from_previous_step_m`, `street_name`, and `road_ref`.
Missing names and references are `null`. For example:

```json
{"action":"turn_left","distance_from_previous_step_m":607,"street_name":"Rödingsmarkt","road_ref":null}
```

Set `include_geometry: true` to include the road geometry as
`[latitude, longitude]` pairs. It defaults to `false` and does not affect
transit results. Turn cues
are estimated from the path angle where the street label changes. They
can miss turns on same-named or unnamed roads and do not count roundabout
exits. Conditional access and turn restrictions are not checked. Do not
use these directions for navigation.

Set `profile` to `transit` for public transport. The same endpoint
parameters apply. It prefers a direct line, then one change, then
searches for itineraries with more changes. Transfers are between
same-named stops at most 150 metres apart in a straight
line. It does not verify walking paths between platforms. It looks for stops
within 800 metres of each endpoint and does not check service times.
Transit results include `legs` with `line`, `direction`, `board`,
`alight`, `stop_count`, and `transfer_gap_m` (straight-line distance from
the previous leg, or `null` for the first leg). `schedule_checked` and
`walking_paths_checked` are both `false`.

## Tests

Run `cargo test --locked --offline` for tests that need no maps. To also
exercise the MCP server with both Hamburg maps, run:

```sh
HAMBURG_OBF=/path/Germany_hamburg_europe_2.obf \
HAMBURG_WIKI_OBF=/path/Germany_hamburg_europe_2.wiki.obf \
cargo test --locked --offline -- --include-ignored
```
