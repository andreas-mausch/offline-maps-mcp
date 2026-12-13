# Technical reference

For installation and example prompts, see the [quick start](../README.md).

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
- Transit routing combines mapped stop sequences with paths on the foot
  graph. Endpoint snapping and incomplete station mapping limit accuracy.
  Neither service times nor indoor accessibility are verified.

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
./target/release/offline-maps-mcp /absolute/path/Germany_hamburg_europe_2.obf
```

Pass the optional wiki OBF as a second argument to enable article lookup.
The process speaks MCP over standard input and output. If you launch it
in a terminal, it waits for an MCP client handshake rather than
displaying an interactive prompt. It does not open a network port.

For normal use, configure your MCP client to launch the process for you.
For example, from the OpenCode project where you want to use it:

```sh
opencode mcp add offline-maps-mcp -- /absolute/path/to/target/release/offline-maps-mcp \
  /absolute/path/Germany_hamburg_europe_2.obf
opencode mcp list
```

Call `list_maps` to check which files loaded. The creation time comes from
the OBF header, not the filesystem, and does not guarantee data freshness.

## MCP tool reference

All tools advertise an `outputSchema` and return `structuredContent`.
The text block contains the same data serialized as JSON for clients that
only read text blocks. The local transport remains MCP over stdio.

- `list_maps`: `maps` contains metadata from the OBF directory. Pass
  `{"details":true}` to decode routing and transit data and include coverage
  counts and `route_types` (accepted filter values by profile).

Startup reads only the top-level OBF directory. Nearby POI searches use
the on-disk spatial index to decode relevant tiles one at a time. POI name
and Wikipedia searches stream tiles without retaining the full dataset.
Reverse geocoding builds a street bounding-box index on first use by
scanning one OBF `StreetIndex` record at a time. It retains offsets and
computed address bounds, not the decoded address list, and only reloads
records whose address bounds intersect the query area.
Address name search reads the on-disk name index and fetches referenced
street and city records on demand. Routing still loads full sections on
first use.

The goal for all map data, including addresses, roads, and transit, is to
read only the blocks needed for a query, without loading entire datasets
into RAM. Nearby POI searches and reverse geocoding share an LRU cache with a
512 MiB budget based on estimated allocation sizes. This budget does not
cap total process memory or memory used by active queries. Global POI and
Wikipedia scans bypass the cache so they do not evict local tiles.
- `search_addresses`, `search_pois`, and `nearby_pois`: `hits` is an
  array, empty when there are no matches. Nearby hits include `distance_m`.
- `nearby_transit`: `hits` contains nearby mapped stops with their lines and
  directions. See [Nearby public transport](#nearby-public-transport).
- `reverse_geocode`: `hit` is an address with `distance_m`, or `null`.

Address hits expose `street` (the original OBF street name, including any
qualifier), `house_number`, and `postcode`. `label` combines the street and
house number for display. `obf_address_group` replaces `city`: it identifies
the parent group in the OBF address index, not the postal locality.
- `search_wiki`: `hit` contains `name`, `language`, and `html`, or is `null`.
- `route`: see the road, transit, and no-route results below.

| Tool                  | Required arguments                              | Optional arguments                       |
| --------------------- | ----------------------------------------------- | ---------------------------------------- |
| `list_maps`           | None                                            | `details` (defaults to `false`)          |
| `search_addresses`    | `query` (street and house number)               | None                                     |
| `reverse_geocode`     | `lat`, `lon`, `radius_m`                        | None                                     |
| `search_pois`         | `query` (name substring or exact subtype)       | None                                     |
| `search_pois_by_name` | `query` (name words or prefixes)                | None                                     |
| `nearby_pois`         | `lat`, `lon`, `radius_m`                        | `subtypes`, `limit`                      |
| `nearby_transit`      | `lat`, `lon`, `radius_m`                        | `filters`, `limit`                       |
| `search_wiki`         | `query` (place name), `language` (e.g. `de`)    | None                                     |
| `route`               | `start_lat`, `start_lon`, `end_lat`, `end_lon`  | `profile`, `include_geometry`, `filters` |

- Coordinates are numbers in decimal degrees: latitude from −90 to 90,
  longitude from −180 to 180 (inclusive).
- `radius_m` is a positive number in metres. Route distances and transit
  transfer gaps are also reported in metres.
- `query`, `subtype`, and `language` are strings. Use an OBF subtype such
  as `cafe` for `subtype`.
- `profile` defaults to `car`. The accepted values are `car`, `bicycle`,
  `foot`, and `transit`.

### Nearby public transport

For example, call `nearby_transit` with
`{"lat":53.5928,"lon":10.0167,"radius_m":500}` to find mapped lines near
Borgweg in Hamburg. No destination is required. Hits contain `name`, `lat`,
`lon`, straight-line `distance_m`, and `lines`. Stops with exactly the same
name and coordinates are grouped; separate platforms may appear as separate
hits. Results are nearest first. `limit` defaults to 30 stops, not 30 lines.

Each line entry contains the line reference (`line`), OBF route type (`mode`),
and name of the last mapped stop in the route variant (`direction`). `mode`
and `direction` are `null` if unavailable. `terminates_here` flags variants
whose last mapped stop is this hit. Results show mapped service only, not
boarding rules, timetables, or live departures. `hits` is empty when no
matching mapped stops are found.

Use `filters`, for example `{"include":["bus"]}`, to restrict the line
entries to specific OBF transit types. A stop is included only if at least
one line matches. The lookup uses the same lazily loaded OBF transit data
as routing; it does not load the road graph.

### Route type filters

Add `filters` to the route arguments, alongside the coordinates:

| Goal | Additional arguments |
| --- | --- |
| Only subway rides | `"profile":"transit", "filters":{"include":["subway"]}` |
| No motorways or ramps | `"profile":"car", "filters":{"exclude":["motorway","motorway_link"]}` |

Call `list_maps` with `{"details":true}` and read `route_types.car`, `.bicycle`, `.foot`, or
`.transit` for the complete, sorted list of valid values. There is no
fixed list: these are the exact case-sensitive types in the loaded
routing data for each profile. Road profiles match the OBF `highway`
value; transit matches the OBF route type. `motorway` is the main
carriageway and `motorway_link` covers motorway ramps. A value not listed
for the selected profile (including one absent from the loaded maps)
is an input error.

Omit `include` to allow all types; an empty `include` allows none.
`exclude` takes precedence over `include`. Filters never override profile
access rules. They apply before endpoint snapping and during road search;
for transit they restrict rides, not walking legs. If no matching path
exists, the result is `no_route`. The legacy `transit_modes` allowlist is
still supported for transit but cannot be combined with `filters`.

## Hamburg examples

Use `search_pois_by_name` with `{"query":"Michaelis"}` to find St. Michael's
Church (the Michel). To find cafés within 500 metres, call `nearby_pois`
with `{"lat":53.5484,"lon":9.9788,"radius_m":500,"subtypes":["cafe"]}`.
List multiple subtypes to match any of them, or omit `subtypes` (or pass
`[]`) to include all types. Results are nearest first, with a default
limit of 30. Set `limit` to change it.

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

`search_pois_by_name` returns up to 30 `hits` from indexed POI sections.
Each query word must match the start of a word in the displayed name
(case-insensitive, no spelling or accent expansion). Sections without a
name index are skipped. Use `search_pois` for arbitrary substrings or
exact subtype matches; that tool still scans POI sections.

`route` finds a path between mapped vertices within 100 metres of the
supplied endpoints. The car profile minimizes estimated driving time
using speeds by road class. It does not use posted speed limits, traffic,
or delays at intersections. Bicycle and foot still minimize distance.
The server reuses the OBF routing section directory and rule tables across
requests. Road blocks are still decoded on demand to build routing tiles.

The `list_maps` response reports `hh_routing_sections` per map. These
OsmAnd indexes contain shortcuts for specific profile variants and map
editions. The router does not use them: their costs and admissible roads
need not match this server's cost model or the request's road filters.
Recomputing the cost of a single HH result would not rule out a better
path under the server's rules.

For example, from the Michel towards a nearby road west of Hamburg City Hall:

```json
{"start_lat":53.5484,"start_lon":9.9788,"end_lat":53.5500,"end_lon":9.9900}
```

The optional `profile` is `car` (default), `bicycle`, or `foot`.
The tool advertises an `outputSchema` and returns `structuredContent`,
with the same JSON in a text block for older clients. Every result has
`profile` and `status`: `road`, `transit`, or `no_route`.

Road results include `distance_m` and `maneuvers`. Car results also include
the class-based estimate `estimated_duration_s`. Each maneuver has an
`action`, `distance_from_previous_step_m`, `street_name`, and `road_ref`.
`motorway_entry` marks an on-ramp, `motorway_exit` an off-ramp, and
`motorway_interchange` a change between motorway references. `road_ref`
identifies the motorway entered (or left for an exit); an interchange
also gives `from_road_ref`. The optional `nearby_junction` is a
match from nearby junction POIs, not an explicit graph link. It includes
`ref` when a matching POI supplies an exit number. Its distance
is measured from the nearer ramp endpoint. Conflicting names or exit
numbers suppress the match rather than choosing one by distance alone.
Missing names and references are `null`. `way_type` is the OBF highway
tag of the segment entered. For unnamed turns, `toward_street_name`
can identify the next named street on the route without naming the
segment entered. For example:

On unnamed paths, a junction with a named road branching to both sides
can add optional `crossing_hints` to the preceding maneuver. Each hint
contains the crossed `street_name` and `distance_from_maneuver_m` along
the path. Hints do not split maneuvers or guarantee a marked or legally
usable crossing. A short connector at a detected crossing can be grouped
into the preceding instruction when the unnamed path continues in the
same direction. Maneuver distances measure distance along the route,
not necessarily distance on the named street.

```json
{"action":"turn_left","distance_from_previous_step_m":607,"street_name":"Rödingsmarkt","road_ref":null}
```

Set `include_geometry: true` to include the road geometry as
`[latitude, longitude]` pairs. It defaults to `false` and also applies to
walking legs in transit results. Turn cues
are estimated from the path angle where the street label changes. They
can miss turns on same-named or unnamed roads and do not count roundabout
exits. Conditional access and turn restrictions are not checked. Do not
use these directions for navigation.

Set `profile` to `transit` for public transport. The same endpoint
parameters apply. The response contains `itineraries` with ordered
`walk` and `ride` legs, transfer counts, and total walking distances.
It searches up to three transfers and offers more-transfer alternatives
when they reduce walking. A per-stop ranking penalty discourages transit
detours; it is not a travel-time estimate. `schedule_checked` is `false`.

Endpoint stop candidates are within 800 m in a straight line. Transfer
candidates have the same name and are within 150 m. Non-coincident points
need a foot-graph path (up to 1,600 m at endpoints or 400 m at transfers).
If no candidate itinerary satisfies these checks, the result is `no_route`.
Walk legs include maneuvers and expose unrouted endpoint snap gaps as
`start_snap_m` and `end_snap_m`. `distance_m` is the mapped path length;
the itinerary's `walking_distance_m` includes the gaps for ranking.
`walking_paths_checked` refers to graph connectivity, not verified
platform access or the snap gaps.

## Tests

Run `cargo test --locked --offline` for tests that need no maps. To also
exercise the MCP server with both Hamburg maps, run:

```sh
HAMBURG_OBF=/path/Germany_hamburg_europe_2.obf \
HAMBURG_WIKI_OBF=/path/Germany_hamburg_europe_2.wiki.obf \
cargo test --locked --offline -- --include-ignored
```
