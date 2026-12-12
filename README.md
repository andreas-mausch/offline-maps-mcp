# geo-osm-obf-mcp

Lokaler Rust-MCP-Server über stdio. Derzeit verfügbar: `list_maps`.
Adresssuche, POIs, Wiki und Routing sind noch nicht implementiert.

## Hamburg als Testkarte

Einmalig die [Hamburger Standardkarte von OsmAnd](https://download.osmand.net/download.php?standard=yes&file=Germany_hamburg_europe_2.obf.zip)
herunterladen und entpacken. Server und Test greifen danach nur auf die
lokale Karte zu. Für `cargo --offline` müssen die Rust-Abhängigkeiten
bereits lokal vorhanden sein.

```sh
cargo run --offline -- /pfad/Germany_hamburg_europe_2.obf
HAMBURG_OBF=/pfad/Germany_hamburg_europe_2.obf cargo test --offline --test mcp -- --ignored
```

Referenz für die kommenden Suchtests: der Hamburger Michel
(Hauptkirche St. Michaelis), Englische Planke 1. Er dient als Beispiel
für Namenssuche, Adresssuche und Cafés in der Umgebung.
