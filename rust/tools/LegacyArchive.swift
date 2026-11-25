// macOS-only conversion of the former Swift app's SceneKit project archives.
import SceneKit
import AppKit
import simd

extension SIMD4 where Scalar == Float {
    var xyz: SIMD3<Float> { SIMD3(x, y, z) }
}

struct Triangle: Codable {
    let positions: [[Float]]
    let normals: [[Float]]
    let uv: [[Float]]
    let uv1: [[Float]]
    let material: Int
}

struct Mesh {
    var triangles: [Triangle]

    @MainActor init(root: SCNNode, materials: [SCNMaterial]) throws {
        triangles = []
        var failure: Error?
        root.enumerateChildNodes { node, _ in
            var ancestor: SCNNode? = node
            while let current = ancestor { if current.isHidden { return }; ancestor = current.parent }
            guard let geometry = node.geometry else { return }
            do {
                let transform = node.simdWorldTransform
                let normalTransform = simd_transpose(simd_inverse(simd_float3x3(columns: (transform.columns.0.xyz, transform.columns.1.xyz, transform.columns.2.xyz))))
                let positionSource = geometry.sources(for: .vertex).first
                let normalSource = geometry.sources(for: .normal).first
                let uvSources = Array(geometry.sources(for: .texcoord).prefix(2))
                let positions = try Self.vectors(positionSource, required: true)
                let normals = try Self.vectors(normalSource)
                let texcoords = try uvSources.map { try Self.vectors($0) }
                func channel(_ source: SCNGeometrySource?) -> Int {
                    guard let source, let index = geometry.sources.firstIndex(where: { $0 === source }),
                          let channels = geometry.geometrySourceChannels, channels.indices.contains(index) else { return 0 }
                    return channels[index].intValue
                }
                let channels = [channel(positionSource), channel(normalSource), channel(uvSources.first), channel(uvSources.count > 1 ? uvSources[1] : uvSources.first)]
                func uv(_ corner: [Int]) -> SIMD4<Float> {
                    let a = texcoords.first.flatMap { $0.indices.contains(corner[2]) ? $0[corner[2]] : nil } ?? .zero
                    let b = texcoords.count > 1 && texcoords[1].indices.contains(corner[3]) ? texcoords[1][corner[3]] : a
                    return SIMD4(a.x, a.y, b.x, b.y)
                }
                for (elementIndex, element) in geometry.elements.enumerated() {
                    let localMaterials = geometry.materials
                    let material = localMaterials.isEmpty ? nil : localMaterials[elementIndex % localMaterials.count]
                    let materialIndex = material.flatMap { selected in materials.firstIndex { $0 === selected } } ?? materials.count
                    let indices = try Self.indices(element, positions: positions, channels: channels)
                    for originalOffsets in indices {
                        let offsets = simd_determinant(transform) < 0 ? [originalOffsets[0], originalOffsets[2], originalOffsets[1]] : originalOffsets
                        guard offsets.allSatisfy({ positions.indices.contains($0[0]) }) else { throw OpenPBRError.invalid("Mesh index exceeds vertex count") }
                        let p = offsets.map { (transform * SIMD4(positions[$0[0]], 1)).xyz }
                        let cross = simd_cross(p[1] - p[0], p[2] - p[0])
                        guard simd_length_squared(cross) > 1e-20 else { continue }
                        let geometric = simd_normalize(cross)
                        let n = offsets.map { corner -> SIMD3<Float> in
                            let index = corner[1]
                            guard normals.indices.contains(index) else { return geometric }
                            let value = normalTransform * normals[index]
                            return simd_length_squared(value) > 1e-20 ? simd_normalize(value) : geometric
                        }
                        let tex = offsets.map(uv)
                        triangles.append(Triangle(
                            positions: p.map { [$0.x, $0.y, $0.z] },
                            normals: n.map { [$0.x, $0.y, $0.z] },
                            uv: tex.map { [$0.x, $0.y] },
                            uv1: tex.map { [$0.z, $0.w] },
                            material: materialIndex
                        ))
                    }
                }
            } catch { failure = error }
        }
        if let failure { throw failure }
    }

    private static func vectors(_ source: SCNGeometrySource?, required: Bool = false) throws -> [SIMD3<Float>] {
        guard let source else { if required { throw OpenPBRError.invalid("Mesh has no positions") }; return [] }
        guard source.usesFloatComponents, [4, 8].contains(source.bytesPerComponent), source.componentsPerVector >= 2 else {
            throw OpenPBRError.invalid("Unsupported mesh component representation")
        }
        return try source.data.withUnsafeBytes { bytes in
            try (0..<source.vectorCount).map { index in
                var value = SIMD3<Float>(repeating: 0)
                for component in 0..<min(3, source.componentsPerVector) {
                    let offset = source.dataOffset + index * source.dataStride + component * source.bytesPerComponent
                    guard offset >= 0, offset + source.bytesPerComponent <= bytes.count else { throw OpenPBRError.invalid("Truncated mesh source") }
                    value[component] = source.bytesPerComponent == 4 ? bytes.loadUnaligned(fromByteOffset: offset, as: Float.self) : Float(bytes.loadUnaligned(fromByteOffset: offset, as: Double.self))
                }
                guard value.x.isFinite, value.y.isFinite, value.z.isFinite else { throw OpenPBRError.invalid("Non-finite mesh data") }
                return value
            }
        }
    }
    private static func indices(_ element: SCNGeometryElement, positions: [SIMD3<Float>], channels: [Int]) throws -> [[[Int]]] {
        guard [1, 2, 4].contains(element.bytesPerIndex) else { throw OpenPBRError.invalid("Unsupported mesh index size") }
        let values: [Int] = element.data.withUnsafeBytes { bytes in
            (0..<(bytes.count / element.bytesPerIndex)).map { index in
                let offset = index * element.bytesPerIndex
                switch element.bytesPerIndex {
                case 1: return Int(bytes.loadUnaligned(fromByteOffset: offset, as: UInt8.self))
                case 2: return Int(bytes.loadUnaligned(fromByteOffset: offset, as: UInt16.self))
                default: return Int(bytes.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
                }
            }
        }
        let polygon = element.primitiveType == .polygon
        let headerCount = polygon ? element.primitiveCount : 0
        guard values.count >= headerCount else { throw OpenPBRError.invalid("Truncated polygon counts") }
        let faceCounts = polygon ? Array(values.prefix(headerCount)) : []
        let cornerCount: Int
        switch element.primitiveType {
        case .triangles: cornerCount = element.primitiveCount * 3
        case .triangleStrip: cornerCount = element.primitiveCount + 2
        case .polygon:
            guard faceCounts.allSatisfy({ $0 >= 3 && $0 <= values.count }) else { throw OpenPBRError.invalid("Invalid polygon counts") }
            cornerCount = faceCounts.reduce(0, +)
        default: return []
        }
        let channelCount = max(element.indicesChannelCount, 1)
        guard values.count >= headerCount + cornerCount * channelCount, channels.allSatisfy({ $0 >= 0 && $0 < channelCount }) else { throw OpenPBRError.invalid("Truncated or invalid mesh index channels") }
        let corners: [[Int]] = (0..<cornerCount).map { corner in
            channels.map { channel in values[headerCount + (element.hasInterleavedIndicesChannels ? corner * channelCount + channel : channel * cornerCount + corner)] }
        }
        guard corners.allSatisfy({ positions.indices.contains($0[0]) }) else { throw OpenPBRError.invalid("Mesh index exceeds vertex count") }
        var triangles: [[Int]] = []
        switch element.primitiveType {
        case .triangles: triangles = (0..<element.primitiveCount).map { [$0*3, $0*3+1, $0*3+2] }
        case .triangleStrip: triangles = (0..<element.primitiveCount).map { $0%2 == 0 ? [$0,$0+1,$0+2] : [$0+1,$0,$0+2] }
        case .polygon:
            let cornerPositions = corners.map { positions[$0[0]] }
            var cursor = 0
            for count in faceCounts {
                triangles += try triangulate(Array(cursor..<(cursor+count)), positions: cornerPositions)
                cursor += count
            }
        default: break
        }
        return triangles.map { $0.map { corners[$0] } }
    }

    /// Ear clipping after projection onto the polygon's dominant plane. Unlike a
    /// triangle fan, this preserves concave faces produced by the USD importer.
    static func triangulate(_ face: [Int], positions: [SIMD3<Float>]) throws -> [[Int]] {
        if face.count == 3 { return [face] }
        var normal = SIMD3<Float>(repeating: 0)
        for i in face.indices {
            let a = positions[face[i]], b = positions[face[(i+1)%face.count]]
            normal += simd_cross(a, b)
        }
        let absolute = simd_abs(normal)
        let axis = absolute.x >= absolute.y && absolute.x >= absolute.z ? 0 : (absolute.y >= absolute.z ? 1 : 2)
        let points = face.map { index -> SIMD2<Double> in
            let p = positions[index]
            return axis == 0 ? SIMD2(Double(p.y), Double(p.z)) : (axis == 1 ? SIMD2(Double(p.x), Double(p.z)) : SIMD2(Double(p.x), Double(p.y)))
        }
        func cross(_ a: SIMD2<Double>, _ b: SIMD2<Double>, _ c: SIMD2<Double>) -> Double {
            (b.x-a.x)*(c.y-a.y)-(b.y-a.y)*(c.x-a.x)
        }
        var area = 0.0
        for i in points.indices { let a=points[i], b=points[(i+1)%points.count]; area += a.x*b.y-a.y*b.x }
        guard abs(area) > 1e-24 else { return [] }
        let sign = area > 0 ? 1.0 : -1.0
        let tolerance = max(abs(area)*1e-12, 1e-24)
        var remaining = Array(face.indices), result: [[Int]] = []
        while remaining.count > 3 {
            var clipped = false
            for i in remaining.indices {
                let before = remaining[(i+remaining.count-1)%remaining.count], current = remaining[i], after = remaining[(i+1)%remaining.count]
                let a=points[before], b=points[current], c=points[after]
                let turn = cross(a,b,c)*sign
                if abs(turn) <= tolerance { remaining.remove(at: i); clipped = true; break }
                if turn < 0 { continue }
                let contains = remaining.contains { candidate in
                    if candidate == before || candidate == current || candidate == after { return false }
                    let p=points[candidate]
                    return cross(a,b,p)*sign >= -tolerance && cross(b,c,p)*sign >= -tolerance && cross(c,a,p)*sign >= -tolerance
                }
                if !contains {
                    result.append([face[before],face[current],face[after]])
                    remaining.remove(at: i); clipped = true; break
                }
            }
            guard clipped else { throw OpenPBRError.invalid("Cannot triangulate a self-intersecting or degenerate polygon") }
        }
        if remaining.count == 3 { result.append(remaining.map { face[$0] }) }
        return result
    }

}

struct Archive: Decodable {
    struct Binding: Decodable {
        let path: [Int]
        let slot: Int
        let material: Int
    }
    let formatVersion: Int
    let materials: [OpenPBRMaterial]
    let bindings: [Binding]
}

struct PortableMesh: Encodable {
    let formatVersion = 1
    let name: String
    let materials: [OpenPBRMaterial]
    let triangles: [Triangle]
}

struct Camera: Encodable {
    let cameraTransform: [Float]
    let cameraScale: Double
    let cameraSensorHeight: Double
}

@main struct Converter {
    @MainActor static func main() {
        do {
            try convert()
        } catch {
            FileHandle.standardError.write(Data((error.localizedDescription + "\n").utf8))
            exit(EXIT_FAILURE)
        }
    }

    @MainActor static func convert() throws {
        guard (3...4).contains(CommandLine.arguments.count) else {
            throw OpenPBRError.invalid("Usage: beaver-legacy-archive project.beaver output-directory")
        }
        let project = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
        let output = URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true)
        if !CommandLine.arguments.contains("--camera-only") {
            try convertMesh(project: project, output: output)
        }
        try convertCamera(project: project, output: output)
    }

    @MainActor static func convertMesh(project: URL, output: URL) throws {
        let scene = try SCNScene(url: project.appendingPathComponent("Asset.scn"), options: [.checkConsistency: true])
        let root = scene.rootNode
        let assetRoot = root.childNodes.first(where: { $0.name == "Beaver3D.Model" }) ?? root
        var materials: [SCNMaterial] = []
        var seen = Set<ObjectIdentifier>()
        assetRoot.enumerateHierarchy { node, _ in
            for material in node.geometry?.materials ?? [] where seen.insert(ObjectIdentifier(material)).inserted {
                materials.append(material)
            }
        }
        var restored: [ObjectIdentifier: OpenPBRMaterial] = [:]
        let archiveURL = project.appendingPathComponent("OpenPBR.json")
        if FileManager.default.fileExists(atPath: archiveURL.path) {
            let archive = try JSONDecoder().decode(Archive.self, from: Data(contentsOf: archiveURL))
            guard archive.formatVersion == 1 else { throw OpenPBRError.invalid("Unsupported OpenPBR archive version") }
            for binding in archive.bindings {
                var node = assetRoot
                for index in binding.path {
                    guard node.childNodes.indices.contains(index) else { throw OpenPBRError.invalid("Missing material binding node") }
                    node = node.childNodes[index]
                }
                guard let slots = node.geometry?.materials, slots.indices.contains(binding.slot),
                      archive.materials.indices.contains(binding.material) else {
                    throw OpenPBRError.invalid("Invalid material binding")
                }
                restored[ObjectIdentifier(slots[binding.slot])] = archive.materials[binding.material]
            }
        }
        let mesh = try Mesh(root: root, materials: materials)
        let surface = materials.map { restored[ObjectIdentifier($0)] ?? OpenPBRMaterial(legacy: $0) }
        let snapshot = PortableMesh(
            name: project.deletingPathExtension().lastPathComponent,
            materials: surface + [OpenPBRMaterial()],
            triangles: mesh.triangles
        )
        try JSONEncoder().encode(snapshot).write(to: output.appendingPathComponent("Asset.mesh.json"))
    }

    @MainActor static func convertCamera(project: URL, output: URL) throws {
        let cameraURL = project.appendingPathComponent("Camera.scn")
        if FileManager.default.fileExists(atPath: cameraURL.path) {
            let cameraScene = try SCNScene(url: cameraURL, options: [.checkConsistency: true])
            if let node = cameraScene.rootNode.childNodes.first, let camera = node.camera {
                let matrix = node.simdWorldTransform
                let columns = [matrix.columns.0, matrix.columns.1, matrix.columns.2, matrix.columns.3]
                let view = Camera(
                    cameraTransform: columns.flatMap { [$0.x, $0.y, $0.z, $0.w] },
                    cameraScale: camera.orthographicScale,
                    cameraSensorHeight: camera.sensorHeight
                )
                try JSONEncoder().encode(view).write(to: output.appendingPathComponent("Camera.json"))
            }
        }
    }
}
