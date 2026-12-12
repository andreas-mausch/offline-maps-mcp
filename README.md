# geo-osm-obf-mcp

Lokaler Rust-MCP-Server über stdio. `list_maps` zeigt die geladenen
Karten; `search_pois` sucht lokal nach Name oder exaktem Untertyp.
`nearby_pois` sucht nach exaktem Untertyp und sortiert nach Entfernung.
Adresssuche, Wiki und Routing sind noch offen.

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
Adresssuche. Cafés im Umkreis von 500 m um den Michel liefert
`nearby_pois` mit `{"lat":53.5484,"lon":9.9788,"radius_m":500,"subtype":"cafe"}`.
