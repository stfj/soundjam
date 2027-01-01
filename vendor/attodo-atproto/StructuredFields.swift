import Foundation

// Structured field values for HTTP (RFC 8941, RFC 9651): what HTTP message
// signatures and space MACs are written in. Dictionaries and parameters keep
// their order, as serializing them again has to give the same text.

enum SFBareItem: Equatable {
    case integer(Int64)
    case decimal(Double)
    case string(String)
    case token(String)
    case bytes(Data)
    case boolean(Bool)
}

typealias SFParameters = [(key: String, value: SFBareItem)]

struct SFItem {
    var value: SFBareItem
    var params: SFParameters = []
}

struct SFInnerList {
    var items: [SFItem]
    var params: SFParameters = []
}

enum SFMember {
    case item(SFItem)
    case innerList(SFInnerList)
}

typealias SFDictionary = [(key: String, value: SFMember)]

extension Array where Element == (key: String, value: SFBareItem) {
    subscript(param key: String) -> SFBareItem? {
        last { $0.key == key }?.value
    }
}

extension Array where Element == (key: String, value: SFMember) {
    subscript(member key: String) -> SFMember? {
        last { $0.key == key }?.value
    }
}

struct SFError: Error {
    let message: String
}

// MARK: - Serializing

enum SF {
    static func serialize(_ dictionary: SFDictionary) -> String {
        dictionary.map { key, member in
            switch member {
            case .item(let item) where item.value == .boolean(true):
                key + serialize(item.params)
            case .item(let item):
                key + "=" + serialize(item)
            case .innerList(let list):
                key + "=" + serialize(list)
            }
        }.joined(separator: ", ")
    }

    static func serialize(_ list: SFInnerList) -> String {
        "(" + list.items.map(serialize).joined(separator: " ") + ")" + serialize(list.params)
    }

    static func serialize(_ item: SFItem) -> String {
        serialize(item.value) + serialize(item.params)
    }

    static func serialize(_ params: SFParameters) -> String {
        params.map { key, value in
            value == .boolean(true) ? ";" + key : ";" + key + "=" + serialize(value)
        }.joined()
    }

    static func serialize(_ value: SFBareItem) -> String {
        switch value {
        case .integer(let i): return String(i)
        case .decimal(let d):
            var s = String(format: "%.3f", d)
            while s.hasSuffix("0") && !s.hasSuffix(".0") { s.removeLast() }
            return s
        case .string(let s):
            return "\"" + s.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"") + "\""
        case .token(let t): return t
        case .bytes(let b): return ":" + b.base64EncodedString() + ":"
        case .boolean(let b): return b ? "?1" : "?0"
        }
    }
}
