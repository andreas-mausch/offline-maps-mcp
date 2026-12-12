# geo-osm-obf-mcp

![Offline maps](https://img.shields.io/badge/maps-offline-2E7D32)
![OsmAnd OBF](https://img.shields.io/badge/format-OsmAnd%20OBF-1565C0)
![Experimental](https://img.shields.io/badge/status-experimental-E65100)

**Offline maps for your AI assistant.** Find addresses and nearby places,
look up local Wikipedia articles, and plan routes by car, bike, on foot,
or by public transport. All you need for the map server is one binary
and your OsmAnd maps. No API key or extra map service required.

Map queries stay local to the server. Whether your AI assistant itself
works offline depends on the client and model you use.

## Quick start

1. **Get a map.** Download and unzip the [Hamburg map from OsmAnd](https://download.osmand.net/download.php?standard=yes&file=Germany_hamburg_europe_2.obf.zip).
2. **Build the server.** With Rust installed, run `cargo build --release --locked` from the repository. Add `--offline` if the dependencies are already cached and you want to build without network access.
3. **Connect your MCP client.** Add a local stdio server and configure your client to run this command with your actual paths:

   ```sh
   /absolute/path/to/target/release/geo-osm-obf-mcp \
     /absolute/path/to/Germany_hamburg_europe_2.obf
   ```

Pass more `.obf` paths to load more maps. To check your setup, ask your
assistant: “Which maps are loaded?”

> [!TIP]
> For offline Wikipedia articles, download and unzip the [Hamburg wiki map](https://download.osmand.net/download.php?wiki=yes&file=Germany_hamburg_europe_2.wiki.obf.zip)
> and add it as another argument.

## Try it in Hamburg

- “Find Englische Planke 1, the address of St. Michael’s Church (the Michel).”
- “Which cafés are within 500 metres of the Michel?”
- “Find a walking route from the Michel to Hamburg City Hall.”
- “Summarize the German Wikipedia article about the Michel from the local map.” *(Requires the wiki map.)*

## What to expect

- **Coverage comes from your maps.** The server searches the regions you load. Hamburg is the tested example.
- **Public transport without timetables.** Results show possible rides and mapped walks to, between, and from stops, not departure or arrival times.

> [!WARNING]
> Routing is experimental. The router can miss turns and does not enforce
> turn restrictions. Don't rely on it for navigation.

See the [technical reference](docs/reference.md) for OpenCode setup, tool inputs and outputs, routing details, and tests.
