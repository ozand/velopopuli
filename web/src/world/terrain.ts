import * as THREE from 'three'
import { api } from '../bridge'
import { SURFACES, surfaceTexture } from './surfaces'
import type { WorldLayout } from '../types'
import { SPRITES_FROM, spriteMaterial, treeMaterial, type TreeKit } from './trees'

// The landscape is computed in Rust, off the render thread, and arrives as
// ready-made vertex buffers: square chunks around the rider plus one coarse
// sheet for the distant mountains. This class only decides what to ask for and
// uploads the answers to the GPU.

const MAX_IN_FLIGHT = 6
/** Numbers per tree in a chunk: x, y, z, yaw, width scale, height scale, kind, shade. */
const TREE_FLOATS = 8
/** A chunk's 3D trees are kept in the scene while any of it is within this of the rider, and its
 * sprites while any of it is beyond this: the switching distance, its spread, and room for the
 * camera to be away from the rider. */
const NEAR_TREES_M = SPRITES_FROM + 75
const FAR_TREES_M = SPRITES_FROM - 75

/**
 * One window bay of one storey. It multiplies the wall colour, so it is white
 * except for the window itself; the bottom-left corner is plain wall, which
 * roofs and gables point at.
 */
export function windowTexture(): THREE.CanvasTexture {
  const canvas = document.createElement('canvas')
  canvas.width = 64
  canvas.height = 64
  const ctx = canvas.getContext('2d')!
  ctx.fillStyle = '#ffffff'
  ctx.fillRect(0, 0, 64, 64)
  ctx.fillStyle = '#e2ddd4' // frame and sill
  ctx.fillRect(19, 13, 26, 36)
  ctx.fillStyle = '#3b4656' // glass
  ctx.fillRect(22, 16, 20, 29)
  ctx.fillStyle = '#566477' // a hint of sky reflected in the upper pane
  ctx.fillRect(22, 16, 20, 9)
  ctx.fillStyle = '#e2ddd4'
  ctx.fillRect(31, 16, 2, 29)
  const texture = new THREE.CanvasTexture(canvas)
  texture.colorSpace = THREE.SRGBColorSpace
  texture.wrapS = texture.wrapT = THREE.RepeatWrapping
  texture.anisotropy = 4
  return texture
}

/** Facade IDs come from integral offsets in the repeating window UVs. Keep
 * dimensions in metres so mortar and cladding retain their scale between
 * buildings. The window texture masks the pattern out of the panes and frame. */
function facadeMaterial(): THREE.MeshLambertMaterial {
  const material = new THREE.MeshLambertMaterial({ vertexColors: true, map: windowTexture() })
  material.onBeforeCompile = (shader) => {
    shader.vertexShader = shader.vertexShader
      .replace('#include <common>', '#include <common>\nvarying vec2 vWallMetres;')
      .replace('#include <begin_vertex>', '#include <begin_vertex>\nvWallMetres = vec2(dot(position.xz, vec2(-normal.z, normal.x)), position.y);')
    shader.fragmentShader = shader.fragmentShader
      .replace(
        '#include <common>',
        `#include <common>
varying vec2 vWallMetres;
// Same material IDs and joint sizes as native/shader.wgsl.
float wallShade(float kind, vec2 p, vec2 uv, float pixel) {
  vec2 size = vec2(0.26, 0.083);
  float joint = 0.012;
  float contrast = 0.65;
  if (kind < 2.5) {
    if (kind > 1.5) { size = vec2(0.65, 0.32); joint = 0.022; }
    p.x += 0.5 * size.x * mod(floor(p.y / size.y), 2.0);
  } else if (kind < 4.5) {
    // Match the nearest whole bay and storey instead of cutting through windows.
    p = uv * vec2(3.2, 3.0);
    size = kind < 3.5 ? vec2(3.2, 3.0) : vec2(1.6, 1.5);
    joint = 0.055;
    contrast = kind < 3.5 ? 0.5 : 0.82;
  } else if (kind < 6.5) {
    size = kind < 5.5 ? vec2(3.6, 0.18) : vec2(0.32, 3.0);
    joint = 0.022;
  } else {
    return 1.0 - 0.09 * fract(dot(floor(p * 22.0), vec2(0.371, 0.733))) * (1.0 - smoothstep(0.02, 0.09, pixel));
  }
  vec2 dist = abs(fract(p / size + 0.5) - 0.5) * size;
  float line = 1.0 - smoothstep(0.0, joint + pixel, min(dist.x, dist.y));
  float fade = 1.0 - smoothstep(0.35, 1.0, pixel / min(size.x, size.y));
  return 1.0 - contrast * line * fade * joint / (joint + pixel);
}`
      )
      .replace(
        '#include <map_fragment>',
        `#include <map_fragment>
vec2 footprint = fwidth(vWallMetres);
if (vMapUv.x < -512.0) {
  float kind = floor(0.5 - vMapUv.x / 1024.0);
  float shade = wallShade(kind, vWallMetres, vec2(vMapUv.x + kind * 1024.0, vMapUv.y), max(footprint.x, footprint.y));
  diffuseColor.rgb *= mix(1.0, shade, smoothstep(0.76, 0.99, sampledDiffuseColor.r));
}`
      )
  }
  return material
}

/**
 * Surface of the roads around the route. The first 128 px panel holds the
 * fallback centre line and a blank sample for vertex colours. Panels 1–7
 * carry lane separators. The final five reuse the rider's unmarked road
 * materials, in Rust Surface order. Native rendering uploads this same atlas.
 */
export function waysTexture(): THREE.CanvasTexture {
  const canvas = document.createElement('canvas')
  const panel = 128
  const inset = 8
  const maxLanes = 8
  const materials = ['plain', 'concrete', 'cobbles', 'gravel', 'dirt'] as const
  canvas.width = panel * (maxLanes + materials.length)
  canvas.height = 256
  const ctx = canvas.getContext('2d')!
  ctx.fillStyle = '#ffffff'
  ctx.fillRect(0, 0, panel, canvas.height)
  const paint = (surface: (typeof materials)[number], x: number, width: number) => {
    const source = surfaceTexture(SURFACES.indexOf(surface)).image as HTMLCanvasElement
    // Omit both shoulders and any edge paint: the street supplies its own.
    const edge = (source.width * 29) / 256
    ctx.drawImage(source, edge, 0, source.width - 2 * edge, source.height, x, 0, width, canvas.height)
  }
  paint('plain', 0, 80)
  ctx.fillStyle = '#e8e8e2'
  const dash = (22 / 64) * canvas.height
  ctx.fillRect(23, 0, 2, dash)
  for (let lanes = 2; lanes <= maxLanes; lanes++) {
    paint('plain', (lanes - 1) * panel, panel)
    const start = (lanes - 1) * panel + inset
    const width = panel - 2 * inset
    const line = Math.max(0.75, 4 / lanes)
    for (let lane = 1; lane < lanes; lane++) {
      ctx.fillRect(start + (lane * width) / lanes - line / 2, 0, line, dash)
    }
  }
  materials.forEach((name, i) => paint(name, (maxLanes + i) * panel, panel))
  const texture = new THREE.CanvasTexture(canvas)
  texture.colorSpace = THREE.SRGBColorSpace
  texture.wrapT = THREE.RepeatWrapping
  texture.wrapS = THREE.ClampToEdgeWrapping
  texture.anisotropy = 8
  return texture
}

function gridIndices(cells: number): Uint16Array {
  const row = cells + 1
  const idx: number[] = []
  for (let j = 0; j < cells; j++) {
    for (let i = 0; i < cells; i++) {
      const a = j * row + i
      idx.push(a, a + row, a + 1, a + 1, a + row, a + row + 1)
    }
  }
  return new Uint16Array(idx)
}

interface GridReply {
  positions: Float32Array
  normals: Float32Array
  colors: Float32Array
  trees: Float32Array
  /** Building triangles: positions, normals and colours (three floats per vertex), then UVs (two). */
  buildings: [Float32Array, Float32Array, Float32Array, Float32Array] | null
  /** Water triangles: positions and colours. */
  water: [Float32Array, Float32Array] | null
  /** Triangles of the roads around the route: positions, normals, colours and UVs. */
  roads: [Float32Array, Float32Array, Float32Array, Float32Array] | null
}

/**
 * Splits a mesh reply: `[ground vertices, trees, building vertices, water vertices,
 * road vertices]`, then ground positions, normals and colours; trees; building
 * positions, normals, colours and UVs; water positions and colours; road positions,
 * normals, colours and UVs.
 */
function decodeGrid(buffer: ArrayBuffer): GridReply {
  const [verts, trees, walls, water, roads] = new Uint32Array(buffer, 0, 5)
  let offset = 20
  const take = (length: number): Float32Array => {
    const view = new Float32Array(buffer, offset, length)
    offset += length * 4
    return view
  }
  return {
    positions: take(verts * 3),
    normals: take(verts * 3),
    colors: take(verts * 3),
    trees: take(trees * TREE_FLOATS),
    buildings: walls ? [take(walls * 3), take(walls * 3), take(walls * 3), take(walls * 2)] : null,
    water: water ? [take(water * 3), take(water * 3)] : null,
    roads: roads ? [take(roads * 3), take(roads * 3), take(roads * 3), take(roads * 2)] : null
  }
}

interface Chunk {
  mesh: THREE.Mesh
  /** Per kind of tree present: its trees in 3D (drawn only near the camera) and as sprites (only far from it). */
  trees: { near: THREE.InstancedMesh; far: THREE.InstancedMesh }[]
  buildings: THREE.Mesh | null
  water: THREE.Mesh | null
  roads: THREE.Mesh | null
  /** Vertex positions, kept for ground-height lookups. */
  positions: Float32Array
}

const key = (cx: number, cz: number): string => `${cx},${cz}`

export class Terrain {
  readonly group = new THREE.Group()
  private chunks = new Map<string, Chunk>()
  private pending = new Set<string>()
  private indices: Uint16Array
  private ground = new THREE.MeshLambertMaterial({ vertexColors: true })
  private treesAt = { x: Infinity, z: Infinity }
  private treeMaterial = treeMaterial()
  private spriteMaterial: THREE.MeshLambertMaterial | null = null
  private buildingMaterial = facadeMaterial()
  // Slightly see-through, with a sheen where the sun catches it.
  private waterMaterial = new THREE.MeshPhongMaterial({ vertexColors: true, transparent: true, opacity: 0.86, shininess: 90, specular: 0x8899aa })
  // Paint casing, asphalt and markings in order without mutually occluding them.
  // Only after that, write the road depth to block the transparent water pass.
  private roadDepth = new THREE.MeshBasicMaterial({ colorWrite: false })
  private roadMaterial = new THREE.MeshLambertMaterial({
    vertexColors: true,
    map: waysTexture(),
    depthWrite: false,
    polygonOffset: true,
    polygonOffsetFactor: -2,
    polygonOffsetUnits: -4
  })
  private far: THREE.Mesh
  private farAt = ''
  private farBusy = false
  private centre = { cx: 0, cz: 0 }
  private disposed = false

  constructor(
    private layout: WorldLayout,
    private trees: Promise<TreeKit>
  ) {
    this.indices = gridIndices(layout.cells)
    const farGeo = new THREE.BufferGeometry()
    const farVerts = (layout.farCells + 1) ** 2
    for (const name of ['position', 'normal', 'color']) farGeo.setAttribute(name, new THREE.BufferAttribute(new Float32Array(farVerts * 3), 3))
    farGeo.setIndex(Array.from(gridIndices(layout.farCells)))
    this.far = new THREE.Mesh(farGeo, this.ground)
    this.far.frustumCulled = false
    this.far.visible = false
    this.group.add(this.far)
  }

  /** Loads the landscape immediately around a point and resolves once it is all in place. */
  async prime(x: number, z: number): Promise<void> {
    const { chunk } = this.layout
    const cx = Math.floor(x / chunk)
    const cz = Math.floor(z / chunk)
    this.centre = { cx, cz }
    const jobs: Promise<void>[] = [this.loadFar(x, z)]
    for (let dx = -2; dx <= 2; dx++) for (let dz = -2; dz <= 2; dz++) jobs.push(this.load(cx + dx, cz + dz))
    await Promise.all(jobs)
  }

  /** Requests whatever is missing around (x, z), nearest first, and drops what is far behind. */
  update(x: number, z: number): void {
    const { chunk, viewChunks: view } = this.layout
    const cx = Math.floor(x / chunk)
    const cz = Math.floor(z / chunk)
    this.centre = { cx, cz }
    void this.loadFar(x, z)

    outer: for (let ring = 0; ring <= view; ring++) {
      for (let dx = -ring; dx <= ring; dx++) {
        for (let dz = -ring; dz <= ring; dz++) {
          if (Math.max(Math.abs(dx), Math.abs(dz)) !== ring || dx * dx + dz * dz > (view + 0.5) ** 2) continue
          if (this.pending.size >= MAX_IN_FLIGHT) break outer
          const k = key(cx + dx, cz + dz)
          if (!this.chunks.has(k) && !this.pending.has(k)) void this.load(cx + dx, cz + dz)
        }
      }
    }
    for (const [k, c] of this.chunks) {
      const [kx, kz] = k.split(',').map(Number)
      if (Math.abs(kx - cx) > view + 2 || Math.abs(kz - cz) > view + 2) {
        this.release(c)
        this.chunks.delete(k)
      }
    }
    // Once the rider has moved on a little, sort the chunks' trees into 3D and sprites again.
    if (Math.hypot(x - this.treesAt.x, z - this.treesAt.z) > 20) {
      this.treesAt = { x, z }
      for (const [k, c] of this.chunks) {
        const [kx, kz] = k.split(',').map(Number)
        this.placeTrees(kx, kz, c.trees)
      }
    }
  }

  /**
   * Keeps a chunk's 3D trees only where some of it is near enough to need them, and its
   * sprites only where some of it is far enough; the shaders split the trees between the two
   * one by one.
   */
  private placeTrees(cx: number, cz: number, trees: Chunk['trees']): void {
    const { chunk } = this.layout
    const at = Number.isFinite(this.treesAt.x) ? this.treesAt : { x: (this.centre.cx + 0.5) * chunk, z: (this.centre.cz + 0.5) * chunk }
    const [x0, z0] = [cx * chunk, cz * chunk]
    const nearest = Math.hypot(Math.max(x0 - at.x, 0, at.x - x0 - chunk), Math.max(z0 - at.z, 0, at.z - z0 - chunk))
    const farthest = Math.hypot(Math.max(Math.abs(at.x - x0), Math.abs(at.x - x0 - chunk)), Math.max(Math.abs(at.z - z0), Math.abs(at.z - z0 - chunk)))
    for (const t of trees) {
      t.near.visible = nearest < NEAR_TREES_M
      t.far.visible = farthest > FAR_TREES_M
    }
  }

  private async load(cx: number, cz: number): Promise<void> {
    const k = key(cx, cz)
    if (this.chunks.has(k) || this.pending.has(k)) return
    this.pending.add(k)
    try {
      const data = decodeGrid(await api.ride.chunk(cx, cz))
      // By the time it arrives the rider may have moved on, or the ride may be over.
      const view = this.layout.viewChunks + 2
      if (this.disposed || Math.abs(cx - this.centre.cx) > view || Math.abs(cz - this.centre.cz) > view) return
      const geo = new THREE.BufferGeometry()
      geo.setAttribute('position', new THREE.BufferAttribute(data.positions, 3))
      geo.setAttribute('normal', new THREE.BufferAttribute(data.normals, 3))
      geo.setAttribute('color', new THREE.BufferAttribute(data.colors, 3))
      // Each chunk gets its own index attribute: sharing one would free its GPU buffer
      // for every chunk the first time any chunk is disposed.
      geo.setIndex(new THREE.BufferAttribute(this.indices, 1))
      geo.computeBoundingSphere()
      const mesh = new THREE.Mesh(geo, this.ground)
      this.group.add(mesh)

      // The trees come grouped by kind; each kind is one set of instances drawn two ways.
      const kit = await this.trees
      this.spriteMaterial ??= spriteMaterial(kit.texture)
      const trees: Chunk['trees'] = []
      const count = data.trees.length / TREE_FLOATS
      const holder = new THREE.Object3D()
      const shade = new THREE.Color()
      for (let first = 0; first < count; ) {
        const kind = data.trees[first * TREE_FLOATS + 6]
        let end = first
        while (end < count && data.trees[end * TREE_FLOATS + 6] === kind) end++
        const geometry = kit.models[kind]
        if (geometry) {
          const mesh = new THREE.InstancedMesh(geometry, this.treeMaterial, end - first)
          for (let i = first; i < end; i++) {
            const [x, y, z, yaw, width, tall, , tint] = data.trees.subarray(i * TREE_FLOATS, (i + 1) * TREE_FLOATS)
            holder.position.set(x, y, z)
            holder.rotation.set(0, yaw, 0)
            holder.scale.set(width, tall, width)
            holder.updateMatrix()
            mesh.setMatrixAt(i - first, holder.matrix)
            mesh.setColorAt(i - first, shade.setScalar(tint))
          }
          mesh.instanceMatrix.needsUpdate = true
          if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true
          mesh.computeBoundingSphere()
          // The same trees as sprites, sharing their places and shades.
          const far = new THREE.InstancedMesh(kit.sprites[kind], this.spriteMaterial, end - first)
          far.instanceMatrix = mesh.instanceMatrix
          far.instanceColor = mesh.instanceColor
          far.computeBoundingSphere()
          trees.push({ near: mesh, far })
          this.group.add(mesh, far)
        }
        first = end
      }
      this.placeTrees(cx, cz, trees)
      let buildings: THREE.Mesh | null = null
      if (data.buildings) {
        const walls = new THREE.BufferGeometry()
        walls.setAttribute('position', new THREE.BufferAttribute(data.buildings[0], 3))
        walls.setAttribute('normal', new THREE.BufferAttribute(data.buildings[1], 3))
        walls.setAttribute('color', new THREE.BufferAttribute(data.buildings[2], 3))
        walls.setAttribute('uv', new THREE.BufferAttribute(data.buildings[3], 2))
        walls.computeBoundingSphere()
        buildings = new THREE.Mesh(walls, this.buildingMaterial)
        this.group.add(buildings)
      }
      let water: THREE.Mesh | null = null
      if (data.water) {
        const surface = new THREE.BufferGeometry()
        surface.setAttribute('position', new THREE.BufferAttribute(data.water[0], 3))
        surface.setAttribute('color', new THREE.BufferAttribute(data.water[1], 3))
        // Still water is as good as level; one upward normal serves every vertex.
        const up = new Float32Array(data.water[0].length)
        for (let i = 1; i < up.length; i += 3) up[i] = 1
        surface.setAttribute('normal', new THREE.BufferAttribute(up, 3))
        surface.computeBoundingSphere()
        water = new THREE.Mesh(surface, this.waterMaterial)
        this.group.add(water)
      }
      let roads: THREE.Mesh | null = null
      if (data.roads) {
        const ways = new THREE.BufferGeometry()
        ways.setAttribute('position', new THREE.BufferAttribute(data.roads[0], 3))
        ways.setAttribute('normal', new THREE.BufferAttribute(data.roads[1], 3))
        ways.setAttribute('color', new THREE.BufferAttribute(data.roads[2], 3))
        ways.setAttribute('uv', new THREE.BufferAttribute(data.roads[3], 2))
        ways.computeBoundingSphere()
        roads = new THREE.Mesh(ways, this.roadMaterial)
        roads.renderOrder = 1
        if (water) {
          const depth = new THREE.Mesh(ways, this.roadDepth)
          depth.renderOrder = 2
          roads.add(depth)
        }
        this.group.add(roads)
      }
      this.chunks.set(k, { mesh, trees, buildings, water, roads, positions: data.positions })
    } catch (err) {
      if (!this.disposed) void api.log(`terrain chunk ${k} failed: ${err}`)
    } finally {
      this.pending.delete(k)
    }
  }

  private async loadFar(x: number, z: number): Promise<void> {
    const cell = this.layout.farCell
    // Snap the sheet to its own grid so its vertices don't swim as the rider moves.
    const cx = Math.round(x / cell) * cell
    const cz = Math.round(z / cell) * cell
    if (this.farBusy || this.farAt === key(cx, cz)) return
    this.farBusy = true
    try {
      const data = decodeGrid(await api.ride.far(cx, cz))
      if (this.disposed) return
      const geo = this.far.geometry
      for (const [name, values] of [
        ['position', data.positions],
        ['normal', data.normals],
        ['color', data.colors]
      ] as const) {
        const attr = geo.getAttribute(name) as THREE.BufferAttribute
        ;(attr.array as Float32Array).set(values)
        attr.needsUpdate = true
      }
      this.far.visible = true
      this.farAt = key(cx, cz)
    } catch (err) {
      if (!this.disposed) void api.log(`far terrain failed: ${err}`)
    } finally {
      this.farBusy = false
    }
  }

  /** Ground height under a point, from the loaded chunk there; `null` if that chunk isn't in yet. */
  heightAt(x: number, z: number): number | null {
    const { chunk, cells } = this.layout
    const cx = Math.floor(x / chunk)
    const cz = Math.floor(z / chunk)
    const c = this.chunks.get(key(cx, cz))
    if (!c) return null
    const fx = (x / chunk - cx) * cells
    const fz = (z / chunk - cz) * cells
    const i = Math.min(cells - 1, Math.floor(fx))
    const j = Math.min(cells - 1, Math.floor(fz))
    const u = fx - i
    const v = fz - j
    const h = (ii: number, jj: number): number => c.positions[(jj * (cells + 1) + ii) * 3 + 1]
    return (h(i, j) * (1 - u) + h(i + 1, j) * u) * (1 - v) + (h(i, j + 1) * (1 - u) + h(i + 1, j + 1) * u) * v
  }

  private release(c: Chunk): void {
    this.group.remove(c.mesh)
    c.mesh.geometry.dispose()
    for (const t of c.trees) {
      this.group.remove(t.near, t.far)
      t.near.dispose()
      t.far.dispose()
    }
    if (c.buildings) {
      this.group.remove(c.buildings)
      c.buildings.geometry.dispose()
    }
    if (c.water) {
      this.group.remove(c.water)
      c.water.geometry.dispose()
    }
    if (c.roads) {
      this.group.remove(c.roads)
      c.roads.geometry.dispose()
    }
  }

  dispose(): void {
    this.disposed = true
    for (const c of this.chunks.values()) this.release(c)
    this.chunks.clear()
    this.far.geometry.dispose()
    this.ground.dispose()
    this.treeMaterial.dispose()
    this.spriteMaterial?.dispose()
    this.buildingMaterial.map?.dispose()
    this.buildingMaterial.dispose()
    this.waterMaterial.dispose()
    this.roadMaterial.map?.dispose()
    this.roadMaterial.dispose()
    this.roadDepth.dispose()
  }
}
