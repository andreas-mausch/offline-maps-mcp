# geo-osm-obf-mcp

Lokaler Rust-MCP-Server über stdio. `list_maps` zeigt die geladenen
Karten; `search_pois` sucht lokal nach Name oder exaktem Untertyp.
Adresssuche, Umkreissuche, Wiki und Routing sind noch offen.

## Hamburg als Testkarte

Einmalig die [Hamburger Standardkarte von OsmAnd](https://download.osmand.net/download.php?standard=yes&file=Germany_hamburg_europe_2.obf.zip)
herunterladen und entpacken. Server und Test greifen danach nur auf die
lokale Karte zu. Für `cargo --offline` müssen die Rust-Abhängigkeiten
bereits lokal vorhanden sein.

```sh
cargo run --offline -- /pfad/Germany_hamburg_europe_2.obf
HAMBURG_OBF=/pfad/Germany_hamburg_europe_2.obf cargo test --offline --test mcp -- --ignored
```

`search_pois` mit `{"query":"Michaelis"}` findet die Hauptkirche
St. Michaelis. Englische Planke 1 ist die Referenz für die geplante
Adresssuche; der Michel ist auch der Bezugspunkt für die Umkreissuche.
