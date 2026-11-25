// Material decoding and SceneKit-to-OpenPBR migration from the former Swift app.
import CryptoKit
import AppKit
import SceneKit
import simd

/// OpenPBR Surface 1.1.1. Values and all color textures are resolved in linear sRGB.
struct OpenPBRParameter: Identifiable {
    enum Kind { case scalar, color, boolean, vector }
    let id: String
    let label: String
    let kind: Kind
    let defaultValue: SIMD3<Float>
    let minimum: Float
    let maximum: Float?
    let displayMaximum: Float
    var group: String { id.hasPrefix("thin_film") ? "Thin film" : id.components(separatedBy: "_")[0].capitalized }
    static let all: [OpenPBRParameter] = [
        .init(id: "base_weight", label: "Base Weight", kind: .scalar, defaultValue: SIMD3(repeating: 1.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "base_color", label: "Base Color", kind: .color, defaultValue: SIMD3(0.8, 0.8, 0.8), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "base_diffuse_roughness", label: "Base Diffuse Roughness", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "base_metalness", label: "Base Metalness", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "subsurface_weight", label: "Subsurface Weight", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "subsurface_color", label: "Subsurface Color", kind: .color, defaultValue: SIMD3(0.8, 0.8, 0.8), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "subsurface_radius", label: "Subsurface Radius", kind: .scalar, defaultValue: SIMD3(repeating: 1.0), minimum: 0, maximum: nil, displayMaximum: 1),
        .init(id: "subsurface_radius_scale", label: "Subsurface Radius Scale", kind: .color, defaultValue: SIMD3(1.0, 0.5, 0.25), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "subsurface_scatter_anisotropy", label: "Subsurface Scatter Anisotropy", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: -1, maximum: 1, displayMaximum: 1),
        .init(id: "specular_weight", label: "Specular Weight", kind: .scalar, defaultValue: SIMD3(repeating: 1.0), minimum: 0, maximum: nil, displayMaximum: 1),
        .init(id: "specular_color", label: "Specular Color", kind: .color, defaultValue: SIMD3(1.0, 1.0, 1.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "specular_roughness", label: "Specular Roughness", kind: .scalar, defaultValue: SIMD3(repeating: 0.3), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "specular_roughness_anisotropy", label: "Specular Roughness Anisotropy", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "specular_ior", label: "Specular IOR", kind: .scalar, defaultValue: SIMD3(repeating: 1.5), minimum: 0, maximum: nil, displayMaximum: 3),
        .init(id: "coat_weight", label: "Coat Weight", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "coat_color", label: "Coat Color", kind: .color, defaultValue: SIMD3(1.0, 1.0, 1.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "coat_roughness", label: "Coat Roughness", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "coat_roughness_anisotropy", label: "Coat Roughness Anisotropy", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "coat_ior", label: "Coat IOR", kind: .scalar, defaultValue: SIMD3(repeating: 1.6), minimum: 0, maximum: nil, displayMaximum: 3),
        .init(id: "coat_darkening", label: "Coat Darkening", kind: .scalar, defaultValue: SIMD3(repeating: 1.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "fuzz_weight", label: "Fuzz Weight", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "fuzz_color", label: "Fuzz Color", kind: .color, defaultValue: SIMD3(1.0, 1.0, 1.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "fuzz_roughness", label: "Fuzz Roughness", kind: .scalar, defaultValue: SIMD3(repeating: 0.5), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "transmission_weight", label: "Transmission Weight", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "transmission_color", label: "Transmission Color", kind: .color, defaultValue: SIMD3(1.0, 1.0, 1.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "transmission_depth", label: "Transmission Depth", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: nil, displayMaximum: 1),
        .init(id: "transmission_scatter", label: "Transmission Scatter", kind: .color, defaultValue: SIMD3(0.0, 0.0, 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "transmission_scatter_anisotropy", label: "Transmission Scatter Anisotropy", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: -1, maximum: 1, displayMaximum: 1),
        .init(id: "transmission_dispersion_scale", label: "Transmission Dispersion Scale", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "transmission_dispersion_abbe_number", label: "Transmission Dispersion Abbe number", kind: .scalar, defaultValue: SIMD3(repeating: 20.0), minimum: 0, maximum: nil, displayMaximum: 91),
        .init(id: "thin_film_weight", label: "Thin Film Weight", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "thin_film_thickness", label: "Thin Film Thickness", kind: .scalar, defaultValue: SIMD3(repeating: 0.5), minimum: 0, maximum: nil, displayMaximum: 1),
        .init(id: "thin_film_ior", label: "Thin Film IOR", kind: .scalar, defaultValue: SIMD3(repeating: 1.4), minimum: 0, maximum: nil, displayMaximum: 3),
        .init(id: "emission_luminance", label: "Emission Luminance", kind: .scalar, defaultValue: SIMD3(repeating: 0.0), minimum: 0, maximum: nil, displayMaximum: 1000),
        .init(id: "emission_color", label: "Emission Color", kind: .color, defaultValue: SIMD3(1.0, 1.0, 1.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "geometry_opacity", label: "Geometry Opacity", kind: .scalar, defaultValue: SIMD3(repeating: 1.0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "geometry_thin_walled", label: "Geometry Thin Walled", kind: .boolean, defaultValue: SIMD3(repeating: 0), minimum: 0, maximum: 1, displayMaximum: 1),
        .init(id: "geometry_normal", label: "Geometry Normal", kind: .vector, defaultValue: SIMD3(0, 0, 1), minimum: -1, maximum: 1, displayMaximum: 1),
        .init(id: "geometry_tangent", label: "Geometry Tangent", kind: .vector, defaultValue: SIMD3(1, 0, 0), minimum: -1, maximum: 1, displayMaximum: 1),
        .init(id: "geometry_coat_normal", label: "Geometry Coat Normal", kind: .vector, defaultValue: SIMD3(0, 0, 1), minimum: -1, maximum: 1, displayMaximum: 1),
        .init(id: "geometry_coat_tangent", label: "Geometry Coat Tangent", kind: .vector, defaultValue: SIMD3(1, 0, 0), minimum: -1, maximum: 1, displayMaximum: 1),
    ]
    static let groups = ["Base", "Specular", "Transmission", "Subsurface", "Coat", "Fuzz", "Thin film", "Emission", "Geometry"]
    static func named(_ name: String) -> OpenPBRParameter { all.first { $0.id == name }! }
}

struct OpenPBRTexture: Codable, Equatable {
    enum Channel: Int, Codable, CaseIterable { case red, green, blue, alpha, rgb }
    enum ColorSpace: String, Codable, CaseIterable { case linear, sRGB }
    var data: Data { didSet { contentDigest = Data(SHA256.hash(data: data)) } }
    private(set) var contentDigest = Data()
    var filename: String
    var channel: Channel = .rgb
    var colorSpace: ColorSpace = .linear
    var scale = SIMD2<Float>(repeating: 1)
    var offset = SIMD2<Float>(repeating: 0)
    var texcoord = 0
    init(data: Data, filename: String, channel: Channel = .rgb, colorSpace: ColorSpace = .linear,
         scale: SIMD2<Float> = SIMD2(repeating: 1), offset: SIMD2<Float> = .zero, texcoord: Int = 0) {
        self.data = data; self.filename = filename; self.channel = channel; self.colorSpace = colorSpace
        self.scale = scale; self.offset = offset; self.texcoord = texcoord
        contentDigest = Data(SHA256.hash(data: data))
    }

    private enum CodingKeys: String, CodingKey { case data, filename, channel, colorSpace, scale, offset, texcoord }
    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        self.init(data: try values.decode(Data.self, forKey: .data), filename: try values.decode(String.self, forKey: .filename),
                  channel: try values.decode(Channel.self, forKey: .channel), colorSpace: try values.decode(ColorSpace.self, forKey: .colorSpace),
                  scale: try values.decode(SIMD2<Float>.self, forKey: .scale), offset: try values.decode(SIMD2<Float>.self, forKey: .offset),
                  texcoord: try values.decode(Int.self, forKey: .texcoord))
    }

}

struct OpenPBRInput: Codable, Equatable {
    var value: SIMD3<Float>
    var texture: OpenPBRTexture?
}

struct OpenPBRMaterial: Codable, Equatable {
    static let specificationVersion = "1.1.1"
    var version = specificationVersion
    var name = "OpenPBR Material"
    var inputs: [String: OpenPBRInput] = [:]
    subscript(_ name: String) -> OpenPBRInput {
        get { inputs[name] ?? OpenPBRInput(value: OpenPBRParameter.named(name).defaultValue) }
        set { inputs[name] = newValue }
    }
    func validated() throws -> OpenPBRMaterial {
        guard version == Self.specificationVersion else { throw OpenPBRError.invalid("Unsupported OpenPBR version: \(version)") }
        for (name, input) in inputs {
            guard let definition = OpenPBRParameter.all.first(where: { $0.id == name }) else { throw OpenPBRError.invalid("Unknown OpenPBR input: \(name)") }
            for component in [input.value.x, input.value.y, input.value.z] {
                guard component.isFinite, component >= definition.minimum,
                      definition.maximum.map({ component <= $0 }) ?? true else { throw OpenPBRError.invalid("Invalid value for \(name)") }
            }
            if definition.kind == .boolean, input.value.x != 0 && input.value.x != 1 { throw OpenPBRError.invalid("Invalid boolean: \(name)") }
            if let texture = input.texture {
                guard definition.kind != .boolean else { throw OpenPBRError.invalid("Thin-walled is a uniform boolean and cannot use a texture") }
                guard NSImage(data: texture.data) != nil, texture.texcoord >= 0, texture.texcoord <= 1,
                      texture.scale.x.isFinite, texture.scale.y.isFinite,
                      texture.offset.x.isFinite, texture.offset.y.isFinite else { throw OpenPBRError.invalid("Invalid texture for \(name)") }
            }
        }
        return self
    }

    /// Explicit migration from the legacy SceneKit subset. Texture maps replace constants.
    init(legacy material: SCNMaterial) {
        name = material.name ?? "Material"
        func map(_ name: String, _ property: SCNMaterialProperty, color: Bool = false) {
            var input = self[name]
            if let value = property.contents as? NSNumber { input.value = SIMD3(repeating: value.floatValue) }
            if let value = property.contents as? NSColor, let rgb = value.usingColorSpace(NSColorSpace(cgColorSpace: CGColorSpace(name: CGColorSpace.extendedLinearSRGB)!)!) {
                input.value = simd_max(SIMD3(Float(rgb.redComponent), Float(rgb.greenComponent), Float(rgb.blueComponent)), .zero)
                if name != "emission_color" { input.value = simd_min(input.value, SIMD3(repeating: 1)) }
            }
            var imageData: Data?
            var filename = name + ".png"
            if let url = property.contents as? URL { imageData = try? Data(contentsOf: url); filename = url.lastPathComponent }
            else if let path = property.contents as? String { imageData = try? Data(contentsOf: URL(fileURLWithPath: path)); filename = URL(fileURLWithPath: path).lastPathComponent }
            else if let image = property.contents as? NSImage, let tiff = image.tiffRepresentation {
                imageData = NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:])
                if imageData == nil { imageData = tiff; filename = name + ".tiff" }
            }
            if let imageData {
                input.texture = OpenPBRTexture(data: imageData, filename: filename, channel: color ? .rgb : .red, colorSpace: color ? .sRGB : .linear, texcoord: property.mappingChannel)
                input.value = SIMD3(repeating: 1)
            }
            self[name] = input
        }
        map("base_color", material.diffuse, color: true)
        map("base_metalness", material.metalness)
        map("specular_roughness", material.roughness)
        self["geometry_opacity"].value = SIMD3(repeating: Float(material.transparency))
        if material.transparent.contents != nil {
            map("geometry_opacity", material.transparent)
            if self["geometry_opacity"].texture != nil {
                self["geometry_opacity"].texture?.channel = material.transparencyMode == .aOne ? .alpha : .red
                self["geometry_opacity"].value = SIMD3(repeating: Float(material.transparency))
            } else if let color = material.transparent.contents as? NSColor {
                self["geometry_opacity"].value = SIMD3(repeating: Float(color.alphaComponent * material.transparency))
            }
        }
        // SceneKit's default normal contents is white, not nil. It is a material
        // property sentinel, not an authored world-space normal. Only migrate maps.
        if material.normal.contents != nil {
            map("geometry_normal", material.normal)
            if self["geometry_normal"].texture != nil { self["geometry_normal"].texture?.channel = .rgb }
            else { inputs.removeValue(forKey: "geometry_normal") }
        }
        if material.emission.contents != nil {
            map("emission_color", material.emission, color: true)
            let color = self["emission_color"].value
            let peak = max(color.x, max(color.y, color.z))
            if peak > 0 { self["emission_color"].value = color / peak }
            self["emission_luminance"].value = SIMD3(repeating: self["emission_color"].texture != nil ? 1 : peak)
        }
    }
    init() {}
}

enum OpenPBRError: LocalizedError {
    case invalid(String)
    var errorDescription: String? { if case .invalid(let message) = self { return message }; return nil }
}
