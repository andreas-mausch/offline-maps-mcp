# offline-maps-mcp

![Offline maps](https://img.shields.io/badge/maps-offline-2E7D32)
![OsmAnd OBF](https://img.shields.io/badge/format-OsmAnd%20OBF-1565C0)
![Experimental](https://img.shields.io/badge/status-experimental-E65100)

**Offline maps for your AI assistant.** All you need for the map server is
one binary and your OsmAnd maps. No API key or extra map service required.

Map queries stay local to the server. Whether your AI assistant itself
works offline depends on the client and model you use.

## Features

- **Address search:** Find coordinates by street name and house number.
- **Reverse geocoding:** Find the nearest mapped building address to a
  pair of coordinates.
- **Place search:** Find places by name or within a radius. Filter nearby
  results by type, such as cafés or pharmacies.
- **Nearby public transport:** Find mapped stops and the lines and directions
  serving them, without specifying a destination.
- **Experimental routing:** Plan routes by car, by bike, on foot, or by
  public transport (without timetables).
- **Offline Wikipedia:** Look up articles from a regional `.wiki.obf` map.

## Why I built this

I couldn't find an OpenStreetMap MCP server that met all my requirements:

- Answers map queries without internet access.
- Runs without a separate service, such as a database server.
- Reads freely downloadable map files directly after extraction.
- Requires no manual preprocessing or indexing.

Here's why I chose OsmAnd's `.obf` format:

- **OsmAnd (`.obf`):** Standard regional maps already contain search indexes
  and data prepared for routing.
- **Raw OpenStreetMap extracts (`.osm.pbf`):** They don't include ready-to-use
  search indexes or routing graphs.
- **CoMaps (`.mwm`):** The source code is public, but I couldn't find a
  standalone specification for the map format.

## Quick start

1. **Get a map.** Choose a standard map for your region from the [OsmAnd downloads](https://osmand.net/get_indexes) and unzip it to get an `.obf` file.
2. **Build the server.** With Rust installed, run `cargo build --release --locked` from the repository. Add `--offline` if the dependencies are already cached and you want to build without network access.
3. **Connect your MCP client.** Add a local stdio server and configure your client to run this command with your actual paths:

   ```sh
   /absolute/path/to/target/release/offline-maps-mcp \
     /absolute/path/to/your-region.obf
   ```

Pass individual `.obf` paths, directories, or both. A directory includes all
`.obf` files directly inside it (including `.wiki.obf`), without scanning
subdirectories. Restart the server after adding files. To check your setup, ask your
assistant: “Which maps are loaded?”

> [!TIP]
> For offline Wikipedia articles, download and unzip the wiki map for
> your region, if available, and pass its `.wiki.obf` file as another argument.

## Try it with your map

Pick landmarks in a region you've loaded. For example, with the Hamburg maps:

- “Find Englische Planke 1, the address of St. Michael’s Church (the Michel).”
- “Which cafés are within 500 metres of the Michel?”
- “Which bus and train lines stop within 500 metres of the Michel?”
- “Find a walking route from the Michel to Hamburg City Hall.”
- “Summarize the German Wikipedia article about the Michel from the local map.” *(Requires the wiki map.)*

## What to expect

- **Coverage comes from your maps.** The server is not tied to Hamburg. Results depend on the data in the maps you load. Hamburg is used for integration tests; other regions may vary in coverage.
- **Public transport without timetables.** Nearby results show mapped service, not live departures. Routing shows possible rides and mapped walks to, between, and from stops, not departure or arrival times.

> [!WARNING]
> Routing is experimental. The router can miss turns and does not enforce
> turn restrictions. Don't rely on it for navigation.

See the [technical reference](docs/reference.md) for OpenCode setup, tool inputs and outputs, routing details, and tests.
