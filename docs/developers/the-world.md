# The world

The 3D landscape is built in Rust ([`crates/core/src/world`](../../crates/core/src/world)), from the route, elevation data and OpenStreetMap. The page only uploads the buffers it's given to the GPU (see [Drawing](drawing.md)). All the geometry is computed off the render thread: the road ribbon, terrain chunks, the distant sheet, buildings, bridges, tunnels, barriers and trees.

## The inputs

| Input | Where it comes from | Code |
|---|---|---|
| **The route** | [Routes](routes.md) | `gpx.rs` |
| **Elevation** | "Terrarium" tiles (Tilezen data on AWS Open Data, no key): heights packed into RGB PNGs. Zoom 12, dropping a level until the route and a 6.5 km margin fit in 64 tiles; all fetched in parallel, 15 s budget. Not cached. | `dem.rs` (`Dem::plan`, decoding, sampling), `src-tauri/src/terrain.rs` (fetching) |
| **Buildings, roads, forests, water, bridges, tunnels** | OpenStreetMap vector tiles (Shortbread schema, zoom 14) from `vector.openstreetmap.org`: at most 500 tiles and 80,000 buildings, 40 s budget | `mvt.rs`, `src-tauri/src/mapdata.rs` |
| **Detail the tiles lack** | The Overpass API: building heights and levels, the route's own road tags (surface, width, lanes, trail grades), field boundaries, fords, places and points of interest. Providers are tried [sequentially](connectors-and-services.md#overpass-providers-and-shared-stretches) within a 45 s budget per layer. | `mapdata.rs`, `scenery.rs`, `buildings.rs` |

Map data never fails a ride. Offline, it falls back to what's cached, then to nothing: procedural hills, no buildings, a tarmac road.

### Caching

Map data is cached per route in the store (see [Data and diagnostics](data-and-diagnostics.md)):

- `buildings-<route id>`: footprints, refreshed after 180 days. Completed 20 km stretches survive a failed request. The next load after five minutes retries outstanding stretches, rotating past a failing stretch. Tile outlines fill gaps. Matching uses the extent of the footprint because tile IDs differ from OSM IDs.
- `scenery-<route id>`: geometry and street detail, refreshed after 180 days. A cold load retains every decoded tile even when another request fails or the time budget expires. On the next ride the client requests only missing coordinates. A valid empty tile counts as covered. When replacing an older map, it stages the fresh geometry alongside the usable version until all requested tiles arrive. A missing tile can still leave a visible gap on a first visit.
- Importing the same effective GPX again in the same profile copies compatible local map layers into the new route record. Comparison ignores a leading byte order mark and CRLF versus LF. It does not equate unrelated recordings with the same name or bounds. The two routes can be deleted independently.

Building format 7 and scenery format 9 use road detail version 20 (`WAY_TAGS`). Keep older caches readable offline and change the corresponding version when adding new tags. Both queries keep completed stretches and retry outstanding stretches on the next load after five minutes.

Open the map status under the ride mini-map to see how many stretches returned a complete reply for each requested layer. One stretch may cover less than 20 km. A complete reply can be empty. A separate count shows how many cached building outlines and parts have a usable height or storey count, before visibility and route clearance checks. Neither measure estimates the completeness of OpenStreetMap itself.

**Map incomplete** gives the actual tile count. Reopen the ride to retry missing tiles. **Map details incomplete** indicates that some Overpass stretches are still missing. These retry after five minutes. **Using older map data** indicates a failed refresh with previous data still available. Disabled layers are excluded. [ADR-025](../adr/ADR-025-map-recovery.md) records the fallback policy.

In Road Ride, mapped ground pavements clip water while marked fords remain visible. A negative-layer river or stream without a bridge flag is excluded from new Shortbread scenery where it represents underground water.

### Working with surveyed street detail

- The near-road request uses `out body geom` to retain way node IDs. The matcher checks for an actual shared node near the proposed transfer when both identities are known. Where a tile omits identity, the existing geometric check remains. The matcher honours simple via-node turn restrictions, including bicycle-specific restrictions and exceptions. It skips ambiguous, conditional and via-way rules. This is an aid to interpreting a recording, not a navigation service.
- Indoor passages and roads with restricted access are excluded from normal outdoor matching. Explicit bike permission can override general access on outdoor ways. [Original GPX](routes.md) remains available.
- On a segregated path, the cycle surface takes precedence over the generic surface. With both materials present, the renderer draws two bands. Mapped widths take precedence. Missing band widths default to 2 m for cycling and 1.5 m for walking. The side is illustrative in way order and does not steer the rider.
- The [paving layer](../../crates/core/src/world/paving.rs) uses simple closed ground-level street areas, kerb lines and nodes, and mapped tactile paving. An area outline is never a route candidate. Polygons with holes and multi-level aprons need separate geometry and are excluded.
- Ground-level [steps](../../crates/core/src/world/stairs.rs) use a bounded tread count, open ramp strip and side handrails. Incline direction only orients the tread detail. It supplies no elevation measurement.
- Road condition and lighting vary pavement colour. Mapped shoulders and parking use edge bands within the existing width. These visual hints add no fictional lamps or vehicles and do not alter training elevation or resistance.

## The coordinate frame

Everything is in the route's local metres: `x` east, `z` south, `y` up, with the origin at the route's centroid (see [Routes](routes.md#the-route)). The renderer uses the same frame, so no conversion happens anywhere.

## The height field

[`height.rs`](../../crates/core/src/world/height.rs) answers "how high is the ground here?" for any `(x, z)`, and everything else stands on it.

- **On and near the road** the ground is pinned to the route's own height, so the road never floats or sinks. The ground is flat at road level within 16 m of the centre line, a terrain cell beyond the widest road, so no cell can tilt up over its edge.
- **Beside it** the ground follows the shape real roads are built to: a cutting (slope 1.2, about 50°, steep enough to show as rock) where the terrain is above the road, an embankment (slope 0.67, about 34°, grassed) where it's below. Below the road the ground may fall away from 8 m out. Faces are at most 7 m high: most of a bigger difference is the terrain data being coarse, so it's blended away instead, and from 90 m out the ground is the terrain whatever.
- **Further out** it's the elevation data, shifted to match the route (`dem_offset`). Without data, it's procedural hills (fractal noise).
- **Under bridges** the embankment isn't built, so the valley shows. **Over tunnels** the hill stays, with at least 7 m of cover and 5.4 m of headroom.
- **Water** follows surveyed polygons, including islands. [Water levels](../../crates/core/src/world/water_levels.rs) fit a monotone profile along connected river reaches using robust terrain estimates, stopping at mapped hydraulic breaks. Connected standing water shares one height. These levels are visual estimates. The terrain grid supplies the bed, while [shore clipping](../../crates/core/src/world/water_clip.rs) uses polygon edges and removes duplicate ribbon coverage. Opaque roads write depth before transparent water in both renderers.
- **A velodrome's grounds** are laid level.

## Chunks

The ground is drawn as square chunks of 240 m, each a grid of 24 by 24 cells (10 m cells), streamed in around the rider (`World::chunk`). Six chunks out in every direction are kept. Beyond that a coarse **far sheet** of 96 by 96 cells of 150 m reaches the horizon (`World::far`). `WorldLayout` sends these numbers to the page, so they're set in one place.

A chunk (`GridMesh`) holds:

- **Ground:** positions, normals, and vertex colours from `shade`: meadow tinted by noise, a worn verge beside the road, rock on steep faces, scree and then snow above the tree line, and forest floor, beach or shallows from the map's land cover.
- **Trees:** position, kind, size and turn of each tree (see [Trees](#trees)).
- **Buildings:** positions, normals, colours and texture coordinates for walls and roofs.
- **Water:** lakes, rivers and streams, with the shallows lighter.
- **Roads:** the map's other roads, paths and railways (see [Other roads](#other-roads)).

A chunk takes tens of milliseconds to build. The smoke harness prints how long.

## The route's own road

The road ridden is a separate ribbon (`World::road` → `RoadMesh`) along the route samples, `ROAD_WIDTH` 6.5 m wide by default, in sections of 6 m. Each vertex has a **look** that the page's road material uses to pick a texture:

| Look | Surface |
|---|---|
| 0–4 | Tarmac, concrete, cobbles, gravel, dirt |
| 5 | Tarmac with no centre line (lanes) |
| 6 | Timber (a log bridge) |
| 7 | Singletrack |
| 8 | A ford's stones |
| 9 | A velodrome's track, painted, its inside edge on the right |

### Shared bridges and engineered banks

Road Ride uses the same OSM way-detail request for bridge outlines, bridge ways, retaining walls, embankments, railings and tagged sidewalks. Way tag version 18 also requests paved walks near the route, including the opposite riverbank. The optional infrastructure list defaults to empty when loading earlier data.

- **Bridge membership** uses the span ends and midpoint inside a closed bridge outline, allowing for vector tile rounding. Explicit layer differences keep structures separate. A common slab supports the roads and paths at their mapped offsets. Tram rails follow its grade. At the ends, connected carriageways that converge around the tracks share pavement up to their junction. A continuing divided street keeps its median.
- **Bank selection** uses the water polygon and its islands to identify the dry side. The renderer looks for aligned embankments, retaining walls and railings beside that edge. A tagged sidewalk or a paved path along a river or canal with a parallel main street on the dry side can also qualify over a continuous 20 m section. This requires terrain and water data.
- **Visual estimates** use the shared water profile when available, with a fallback drop of 1.65 m. Raised urban walks of at least 40 m can receive a standard guard where a continuous run has no mapped rail sections. Explicit sections determine their own openings. Intersecting streets and route crossings break the wall.

[Riverfront grading](../../crates/core/src/world/riverfront.rs) compares each bank independently with the river axis. A local DEM crest needs lower approaches on both sides, a sustained parallel street and a matching rise in the channel samples. A sparse correction grid adjusts the visual terrain before roads and buildings sample it. The recorded training elevation is unchanged. The quay mesh, verge exclusion and water cut share the same paved outline. Stair landings keep access through the guard.

A 100–200 m gap in mapped geometry can be a paved urban frontage. In Road Ride, a parallel paved arterial must support at least 60% of the gap and at least two distinct paved accesses must be nearby. This affects the fallback surface only. It never relocates the track onto an adjacent street.

### Road Ride checks at changes of level

- Fit a bridge between the visible approach heights. Use this same grade for the rider, deck, markings and side structures. Keep the recorded training profile separate. Reserve clearance on lower streets and tram tracks crossing the span.
- Where tram tracks occupy a narrow gap between aligned carriageways, extend the paving under the rails. Keep ballast on a separate reservation. At a road crossing the rail heads follow the pavement.
- Compare a competing sidewalk or exit with the surface occupied by the recorded track. Prefer a connected through street on an ambiguous approach. Preserve confident runs on separate paths and departures onto mapped links.
- For buildings, prefer measured heights and storeys. Use building type and a stable footprint-based estimate when needed. Building cache format 7 keeps building use, material identity, finishes, roof geometry, vertical offsets and courtyard rings.

### Matching the route to the map

For a solo **Road ride** with [matching enabled](routes.md#road-ride-matching), the route first matches against nearby map segments using distance, heading and continuity through shared mapped nodes. When GPS samples cut a short corner, the matcher follows both connected street arms to a common mapped vertex. The matched track is resampled once without another corner smoothing pass. This can change the ridden distance and the stations of subsequent landmarks. Uncertain stretches keep their GPX geometry. A short change between a mapped sidewalk and a nearby street does not create another asphalt lane. The rebuilt route supplies the same profile to the rider and the road mesh. With a DEM, matched open stretches reconcile recorded elevation with the ground sampled across and along the corridor. The correction fades smoothly toward unsupported stretches. Bridge decks and tunnel bores keep their distinct levels. Road ride blends the side roads into that profile and omits race barriers. Explicit two-lane tags can place the rider on the traffic side selected in ride setup. Carriageway width and route distances are independent of that visual offset. Width smoothing stops at carriageway-to-path boundaries so a narrow path cannot taper the approaching street. Without a DEM, Road Ride estimates broad ground level from the route elevations and skips decorative terrain hills. The scene keeps overlapping road profiles at a shared level near mapped ground junctions. The surrounding terrain supplies cross-road samples and a smoothed longitudinal profile for roads, so the pavement and the graded roadbed share the same height. On neighboring roads the longitudinal fit can use ground samples up to 70 m to either side of the current station. It suppresses repeated terrain waves and retains steady grades. A marked bridge or tunnel keeps its own level. On ordinary mapped pavement, Road Ride renders the connected OSM network directly and suppresses covered route sections. The rider's displayed height meets the mapped surface; recorded position and grade still come from the route. Explicit lane markings and sidewalk sides come from the matched OSM way. In Road Ride, nearby roads can use width and lane count matched to their own OSM geometry. The existing Overpass request includes tagged carriageways up to 65 m from the route. Walking surfaces stop at road edges. At tagged surface crossings the renderer clips the stripe pattern to the street, respecting explicit unmarked crossings. Parallel bridge spans retain their individual widths, sharing the ridden deck grade where they cross the same water. Ground beneath a building is graded over its footprint and window sills account for the final terrain mesh. An explicit width wins, and an explicit unmarked tag suppresses separators.

[`scenery.rs`](../../crates/core/src/world/scenery.rs) works out which mapped road the route is on, sample by sample. A mapped way matches if it's within 6 m and runs the same way (direction cosine 0.94 or better) for at least 40 m. A match decides, for each sample:

- **Surface** ([`surface.rs`](../../crates/core/src/world/surface.rs), `Surface::from_osm`): `surface=asphalt` and the like → tarmac; `concrete*` → concrete; `sett`, `cobblestone`, `paving_stones` and the like → cobbles; `gravel`, `fine_gravel`, `compacted` → gravel; `dirt`, `earth`, `ground`, `grass`, `mud` → dirt. With no tag, a track or path defaults to dirt or gravel and a road to tarmac. The route's own road tags come from Overpass: a 15 m strip round the route, sampled every 25 m, in stretches of 20 km.
- **Width:** a `width` tag if there is one; otherwise `lanes × 3.25 + 0.5`; otherwise a figure for the road's class (`highway_width`: primary 7 m, residential 5 m, track 3 m, path 2 m, and so on). Road Ride accommodates up to eight mapped traffic lanes (26.5 m). Width smoothing stops at a slip road or a path boundary. A sustained pair of opposing one-way streets can supply estimated dividers when detailed tags are unavailable.
- **Centre line:** only on main roads (motorway, trunk, primary, secondary and tertiary, and their slip roads, `highway_marked`). Anything smaller is tarmac with no line (look 5).
- **Cycling infrastructure:** Shortbread distinguishes dedicated cycleways, footways and steps. For matched roads, Overpass adds bicycle access and any explicit `cycleway:left/right/both=lane` tags. Lane dividers follow the mapped side and use a tagged width where available. Reversing the ride keeps the divider on the same geographic side. A generic lane tag without a side does not produce a divider.
- **Trail grade:** a path or track counts as a trail (`is_trail`). Its grade comes from `mtb:scale` (or `mtb:scale:imba`), else is estimated from the hiking scale `sac_scale` (0–4). Steps count as S2. Trails narrower than 2.5 m are **singletrack**, 1.5 m wide unless tagged.
- **Off the map:** a route more than 100 m from any mapped way (a field, a beach) becomes a 3 m dirt track.
- **Roundabouts:** a closed ring of road under 450 m round is treated as a one-way roundabout, whatever the map says about its direction, so the route is matched to it the right way round.

The `[ride] surfaces … trails … berms … fords … widths …` line in the diagnostics log says what was found.

### Berms

On graded trails, tight turns are banked ([`berms.rs`](../../crates/core/src/world/berms.rs)). The radii are those of the route as ridden, after its corners are rounded (a switchback of a few metres becomes a bend of about 12–15 m). Bends tighter than 30 m start to bank, reaching the full angle at 12 m or tighter, up to 35°. The outside edge rises at most 1 m; the inside edge stays at the trail's height, so the ground beside it is undisturbed. Banks under 2° are left flat. The bank is stored per sample as a cross-slope, and riders stand and lean on it.

### Fords

A ford mapped in OpenStreetMap takes priority on a trail, and a trail crossing a stream away from a bridge or tunnel can also be interpreted as a ford. The trail goes through the water ([`fords.rs`](../../crates/core/src/world/fords.rs)). The trail dips 0.3 m at the crossing, easing back over a sample either side. Its bed is stones (look 8), and the stream runs across it a little below the trail's surface either side, so the water is deepest in the middle. Streams within 15 m are brought down to the ford's level. Riding through is heavier and slower (see [Physics](physics-and-trainer-control.md#the-road-surface)).

### Bridges and tunnels

The map's `bridge=*` and `tunnel=*` ways are matched to the route like roads, but more loosely: within 9 m, direction cosine 0.85. A "tunnel" under 50 m is an underpass, so it's drawn as the road going under a bridge. [`structures.rs`](../../crates/core/src/world/structures.rs) builds:

- **Bridges:** parapets and piers. On a trail, a log bridge with a timber deck.
- **Tunnels:** the bore, the portals, and the land over them. The page dims the light inside (`covered` in `RideInit`).
- **Overbridges:** other roads and railways crossing above the route.

Lit and unlit parts come back separately (`ride_structures`).

## Other roads

[`roads.rs`](../../crates/core/src/world/roads.rs) lays the map's other roads, paths and railways within 700 m of the route (paths within 250 m) on the terrain. Each piece is cut along the terrain mesh's own triangles, so it lies exactly on the ground however that folds. They're drawn as part of each chunk.

## Buildings

[`buildings.rs`](../../crates/core/src/world/buildings.rs) extrudes OpenStreetMap footprints within 350 m of the route into simple blocks standing on the terrain. Height comes from `height`, or `building:levels` × 3 m + 1 m, else a typical height for the building's kind (3 m for a shed, 6.5 m for a house, and so on). The window count uses mapped levels independently of the height. When the tags imply less than 2 m per storey, the height determines the envelope and the windows use the usual 3 m spacing. Underground buildings and canopies (`building=roof`) are left out. Ground-level volumes have a minimum route clearance of 5.5 m. Elevated parts use `min_height` or `building:min_level`. The generator joins closed multipolygon rings, leaves courtyards open, and suppresses a parent when ground parts cover at least 95% of its footprint.

[Appearance](../../crates/core/src/world/appearance.rs) prefers explicit wall and roof colours, then material colours, then the existing palette. A colour list uses the first supported entry. Roofs support flat, gabled, hipped, pyramidal, skillion, round, dome, cone, gambrel and mansard forms. Roof height, slope, levels and orientation guide the geometry. Courtyards and unsupported shapes use a flat cap. The WebGL and native shaders apply metre-scale brick, stone, panel, glass, timber, metal or plaster patterns to tagged walls. Home windows use wider bays. Small utility buildings have plain walls and halls without surveyed levels use one high row. Patterns fade at a distance. No texture downloads are needed.

### Building scale and mapped frontage

[Building scale](../../crates/core/src/world/buildings/scale.rs) keeps the use of each building separate from its height. An unclassified outline starts at 4 m for small or narrow footprints and 7 m otherwise. A large footprint alone never produces a tower. The renderer uses two passes during world preparation.

1. Collect mapped heights, levels and home types in 100 m cells. Exclude parts, elevated volumes, halls and outbuildings. Mark cells close to village and hamlet labels. The existing land tiles can also supply residential, allotment, industrial and farmyard outlines.
2. Consult the surrounding nine cells for each eligible unknown outline. At least three observations are needed for a local median. Only substantial footprints can inherit a taller scale, capped at six estimated levels. Explicit dimensions are never capped. An isolated tower cannot lift a whole street. If surveyed heights are absent, a group of substantial block-shaped outlines can provide weaker evidence in a city. The estimate needs four such footprints with urban or residential context, eight without. The latter case is capped at three storeys. Industrial sites, allotments and village evidence take precedence over this heuristic. A guessed use or height never becomes evidence for another building.

Low-rise homes can use pitched roofs over simple concave footprints. Mapped roof attributes and courtyard openings take precedence. Material and colour defaults are illustrative. A mapped service road beside a home can tint the verge. Gate and entrance nodes split their own mapped boundary before it is drawn. No parcel perimeter is inferred.

The application recomputes old estimates at load time, including offline. Older detailed records with uncertain measurement provenance keep their dimensions until surveyed dimensions replace them. The next connected refresh retrieves missing building use and boundary nodes. Existing rides need no GPX reimport. See [ADR-021](../adr/ADR-021-building-scale.md).

### Residential gardens and entrances

[Gardens](../../crates/core/src/world/vegetation/gardens.rs) use a local index of low-rise homes. Road Ride samples a global 10 m grid with deterministic offsets. Mapped allotments and residential land near a village or hamlet can support extra greenery even where there are no individual tree records. Forests and parks retain their own planting rules. Buildings, paved surfaces, mapped ways, water, surveyed objects and gate openings take precedence. The initial pass adds at most 210 garden plants per chunk, including short groups of shrubs along suitable frontages. The groups leave a gap in front of the home and stop near mapped boundaries and accesses. They are illustrative planting, not a reconstruction of property lines.

The terrain uses a fading lawn colour around eligible houses with residential, allotment or access evidence. Driveway material follows the mapped service road. The renderer uses the same road geometry at bends. An entrance, trim and a small canopy can appear on one suitable outward wall of a home. A low utility building can have paired doors. The visible side is estimated from the route. Courtyards, raised parts, tall or steep facades are excluded.

The existing Overpass corridor includes driveways and keeps optional fence type, material, height and gate positions. A mapped fence near a home can use a panel finish if no type is supplied. Open bars approximate wire mesh. Posts at surveyed openings are distinct from the ends created by clipping a fence at a chunk edge. Older records remain usable until the route refreshes its detail. See [ADR-022](../adr/ADR-022-village-yards.md).

### Rural approaches and small yard details

A second vegetation pass handles low-rise groups beyond the housing polygons. Within 1.4 km of a mapped village or hamlet, a 100 m cell needs at least three eligible low buildings within 175 m of its centre. A local median above three floors rules it out. This wider context affects planting only. A 5 m candidate grid blends trees and shrubs near streets or gardens, with irregular gaps and at most 200 extra plants per chunk. An isolated building in a field does not qualify.

[Short fence sections](../../crates/core/src/world/front_fences.rs) can appear beside a home in a village or allotment, along a mapped minor road with an open approach. A surveyed boundary suppresses estimates nearby. The chunk containing the house owns the choice of side. At most one short section appears per eligible home, with at most 24 sections per chunk. These are decorative, never closed property outlines.

[Small yard objects](../../crates/core/src/world/yard_objects.rs) use a separate budget of 12 per chunk. Cars need a service road, a nearby home, enough space and reasonably level wheel contacts. Mailboxes can also appear on minor streets. Additional planting gives these objects and fences clearance. [Entrance details](../../crates/core/src/world/buildings/frontage.rs) vary the canopy, window trim, shutters and utility door style on suitable low-rise frontages. The building envelope, GPX, surveyed entrances and routing data remain unchanged.

All estimates are visual only and use the existing map response. See [ADR-023](../adr/ADR-023-rural-detail.md).

### Rural road surfaces, planting and utilities

The shared ways texture contains eight paint panels followed by five material panels in `Surface::ALL` order. Keep the Rust UVs and [canvas layout](../../web/src/world/terrain.ts) together. The native renderer receives the same canvas. Nearby unsealed carriageways use the mapped texture with a 12 m repeat and no automatic lane paint. Compacted ground shares the gravel treatment. This affects the visible surface only.

[Verge grass](../../crates/core/src/world/vegetation/grass.rs) uses small fans rooted in the terrain outside the road. It checks mapped ways, crossings, water, openings, fixtures and the local slope. The budget is 600 tufts per 240 m chunk. The six [tree models](../../crates/core/src/world/trees.rs) use layered crowns and height-dependent shading. Distant trees still use sprites.

[Utility detail](../../crates/core/src/world/utilities.rs) uses mapped poles, towers and overhead lines from the existing near-road request. A surveyed span needs consecutive node references and both supports. Buried cable geometry suppresses estimates nearby. Unsupported spans and those with insufficient clearance are discarded. When no utility data covers a rural approach, the renderer samples the mapped street chain for illustrative short runs. It checks clearance over the terrain and ridden surface. These poles do not become map evidence or change route matching. Older scenery can be used without the optional utility field until the next road-detail refresh.

Estimated fence length and setback depend on home size and distance to the street. Both ends and the middle must follow the street and the section must belong to the same yard. End posts and coping are visual details. Missing boundaries stay open at uncertain sites. See [ADR-024](../adr/ADR-024-roadside-detail.md).

## Road and pavement heights

Road Ride samples nearby mapped footways and cycleways at intervals of at most 4 m. Their surface profiles approach the street grade across a narrow verge, with shorter reach for a crossing. Independent levels are preserved at retaining walls and embankments and when the elevation difference reaches 3 m. A grass strip can span facing pavement edges within 4.5 m and 18 cm of one another. This closes the visible depression when the coarser terrain triangles fall towards water. A narrow street-to-path transition interpolates between the two surfaces. At longer gaps only the endpoint correction fades over the first and last 25 m. Bridge, tunnel and ford samples stay outside this interpolation. These corrections affect the displayed route, leaving recorded elevations and training resistance intact.

## Rider placement

[Placement](../../crates/core/src/world/placement.rs) projects nearby rider positions onto the local road normal before limiting lateral motion in both directions. At an entrance, the blend length depends on street width. Short reconstructed turns use a bounded curve. The usable width follows connected pavement, with both ends of a fallback ribbon participating at a split. The rendered centreline, lateral position and [diagnostic findings](../../crates/core/src/trajectory.rs) remain separate. A lane change on a moving road axis is judged by the final line.

## Street detail

[Lane markings](../../crates/core/src/world/roads/markings.rs) use OSM way direction and the supporting carriageway surface. Directional turn arrows and public transport lane symbols require enough information to position them. Refuge islands leave a crossing passage and avoid the rider.

[Bicycle matching](../../crates/core/src/world/road_match.rs) considers bicycle access, directional exceptions and contraflow. A nearby route relation can break a close tie. Membership alone cannot displace a reliable recorded alignment. Only member references and roles are needed from a relation. The renderer never fetches the complete geometry of a distant touring route.

[Street objects](../../crates/core/src/world/objects.rs) use mapped nodes for lamps, signs, signals, transit stops and shelters. A control point on the carriageway can move to the verge. Signs include stop, give-way, no-entry and numeric speed limits when mapped. Transit stops use pictograms. Shelters and benches require map evidence. Positions are indexed once and grounded on the final terrain when a chunk is built.

## Trees

Individual mapped trees take precedence over interpolated tree rows. Spacing continues around bends and defaults to 8 m. Available height, crown diameter, genus and leaf type inform the tree model. Mapped objects reserve space before procedural placement. Extra street trees require mapped grass or a short gap in a surveyed row. Park and garden polygons allow low shrubs near greenery. Wooded parks reuse some forest planting positions for understory to keep the instance budget bounded.

[`trees.rs`](../../crates/core/src/world/trees.rs): six kinds (spruce, pine, broadleaf, birch, a narrow column like a cypress or poplar, and a bush), each one shared low-poly model drawn many times over.

- **Where:** mapped woods are filled on a 5 m lattice at density 0.75. Elsewhere about 180 trees are scattered per chunk. Hedgerows have trees growing out of them too. None grow on the road, in water or on a velodrome's grounds.
- **Which:** the mix follows altitude and latitude. Conifers take over towards the tree line and in the north (from 52° to 62°); broadleaves in the middle latitudes; columns south of about 44°. The **tree line** is `3600 − 38 × |latitude|` metres, at least 600 m.
- **Far away:** from 200 m, with the switch spread over 30 m so it isn't seen as one line the page draws trees as camera-facing sprites (`sprite_frame`).

## Fields

[`fields.rs`](../../crates/core/src/world/fields.rs): field boundaries mapped near the route (`barrier=hedge|wall|fence`, queried within 120 m) stand where the map has them. Elsewhere, within 1 km of the route, a pattern of fields is made up in the style of the region (`Region::at`):

| Region | Boundaries |
|---|---|
| Britain and Ireland | Hedgerows, with a tree growing out of one point in twenty; dry-stone walls in the uplands |
| Normandy, Brittany and the Loire | Bocage: small fields, all hedged |
| The Mediterranean | Terraces and stony fields: mostly dry-stone walls, some hedges |
| Scandinavia | Timber fences |
| The rest of Europe | Big open fields, the odd hedge or fence |
| Everywhere | Timber fences in the mountains |

In hedge country, lanes up to 6 m wide and below 260 m run between **hedge banks** with a gateway now and then. Higher up the lanes cross open moor.

## Barriers

[`barriers.rs`](../../crates/core/src/world/barriers.rs): crowd barriers along both sides of the route, as if the road were closed for a race. They set the road being ridden apart from the map's road network. Sections are 2.5 m long, set back 0.55 m from the road's edge. On bends tighter than 30 m radius (hairpins) they become netting fences. There are none on bridges (they have parapets), in tunnels, along trails or at a velodrome. `ride_barriers` returns `[x, y, z, yaw, distance, look, pitch]` per section, and the page draws only those near the rider.

## Landmarks

[`landmarks.rs`](../../crates/core/src/world/landmarks.rs): signs along the route. Place names where the road enters a town or village, names and heights at the summits of the climbs, and points of interest by the roadside (cafés and the like), each with its distance along the route and the side of the road it stands on. Places come from the map tiles' labels, and must be close to the route to get a sign.

## The velodrome

[`venue.rs`](../../crates/core/src/world/venue.rs) builds a velodrome round a built-in track's route (`World::with_venue`):

- **The track:** as wide as the real one, with tarmac everywhere, no trails or fords. Banked 26° on the bends and 7° on the straights (Herne Hill's 1992 rebuild; published figures range from 18° to 30°), with the banking eased in through the transitions.
- **Markings:** the lines painted across the track: the finish line (white with a black line down the middle), the 200 m line, and the red pursuit lines half-way along each straight.
- **Round it:** the railing, floodlights, the grounds laid level, the stands, the pavilion and the other buildings, placed where they stand at the real track.

Nothing grows on the grounds, and no fields are made up there.

## Adding to the world

- Keep it in `crates/core`, and add a test that builds a small world and checks one fact (see `crates/core/tests/core.rs`).
- If the new thing comes from map data, bump `SCENERY_FORMAT` (or `FORMAT`, or `WAY_TAGS`) so saved routes fetch it.
- Anything per route sample (like `widths`, `surfaces`, `banks`) lives on `Scene`, and goes to the page in `ride_route_data`. If you add one, add it there and read it in `web/src/world/scene.ts`.
- Check it with the smoke harness on a route that has it (see [Good test routes](building-and-testing.md#good-test-routes)).
