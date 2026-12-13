# Offline map server

## Open

- Apply OBF road turn restrictions and verify them with routing tests.
- Improve transit snapping and model station entrances and platforms.
- Add optional local GTFS import for timetable-aware public transport
  routing. Keep OBF-only routing available without a timetable.

## Done

- 2026-12-13: Reuse OBF routing section directories and rule tables across tile loads.
- 2026-12-13: List nearby public transport stops and mapped lines via MCP.
- 2026-12-12: Add foot-graph access, transfers, and egress to transit routes.

- 2026-12-12: Implemented the section directory and MCP inventory.
- 2026-12-12: Verified the Hamburg standard OBF through MCP.
- 2026-12-12: Found the Michel and nearby cafés through MCP.
- 2026-12-12: Found and reverse-geocoded Englische Planke 1 through MCP.
- 2026-12-12: Read the Michel's German article from the Hamburg wiki OBF.
- 2026-12-12: Tested car, bicycle, and foot routing with the Hamburg OBF.
- 2026-12-12: Tested timetable-free OBF routing with multiple transfers.
- 2026-12-12: Documented offline setup and Hamburg integration tests.
