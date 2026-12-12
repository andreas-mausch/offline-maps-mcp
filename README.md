# geo-osm-obf-mcp

Offline Rust MCP server over stdio. `list_maps` lists the loaded maps.
`search_pois` matches a name or exact subtype, and `nearby_pois` finds
POIs of a given subtype within a radius, nearest first.

## Hamburg test map

Download and extract the [Hamburg standard map from OsmAnd](https://download.osmand.net/download.php?standard=yes&file=Germany_hamburg_europe_2.obf.zip).
The server and tests then use only the local map. `cargo --offline`
requires the Rust dependencies to be available locally.

```sh
cargo run --offline -- /path/Germany_hamburg_europe_2.obf
HAMBURG_OBF=/path/Germany_hamburg_europe_2.obf cargo test --offline --test mcp -- --ignored
```

Use `search_pois` with `{"query":"Michaelis"}` to find St. Michael's
Church (the Michel). To find cafés within 500 metres, call `nearby_pois`
with `{"lat":53.5484,"lon":9.9788,"radius_m":500,"subtype":"cafe"}`.

Use `search_addresses` with `{"query":"Englische Planke 1"}` to find
the Michel's mapped address. Pass the returned coordinates and a
`radius_m` to `reverse_geocode` to find the nearest mapped building
address. This does not interpolate house numbers or estimate addresses
from road geometry.

For offline articles, download and extract the [Hamburg wiki map](https://download.osmand.net/download.php?wiki=yes&file=Germany_hamburg_europe_2.wiki.obf.zip).
Pass it as an additional server argument. Call `search_wiki` with
`{"query":"Michaelis","language":"de"}` to read the article HTML
stored in that map. The server does not fetch linked images or pages.
Set `HAMBURG_WIKI_OBF` to the extracted file when running the ignored
integration tests alongside `HAMBURG_OBF`.

`route` finds the shortest road graph path between mapped
vertices within 100 metres of the supplied endpoints. For example,
from the Michel towards a nearby road west of Hamburg City Hall:

```json
{"start_lat":53.5484,"start_lon":9.9788,"end_lat":53.5500,"end_lon":9.9900}
```

The optional `profile` is `car` (default), `bicycle`, or `foot`.
These are basic static access profiles, not navigation. Conditional
access and turn restrictions are not checked.

Set `profile` to `transit` for public transport. The same endpoint
parameters apply. It prefers a direct line, then one change, then
searches for itineraries with more changes. Transfers are between
same-named stops at most 150 metres apart in a straight
line. It does not verify walking paths between platforms. It looks for stops
within 800 metres of each endpoint and does not check service times.
