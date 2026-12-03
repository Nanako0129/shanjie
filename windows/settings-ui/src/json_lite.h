#pragma once

#include <cstdint>
#include <map>
#include <string>
#include <string_view>
#include <variant>
#include <vector>

namespace sj::json {

struct Value;
using Object = std::map<std::string, Value, std::less<>>;
using Array = std::vector<Value>;

struct Value {
    using Storage = std::variant<std::nullptr_t, bool, int64_t, uint64_t, double, std::string, Array, Object>;
    Storage data{nullptr};

    bool IsNull() const noexcept { return std::holds_alternative<std::nullptr_t>(data); }
    bool IsBool() const noexcept { return std::holds_alternative<bool>(data); }
    bool IsString() const noexcept { return std::holds_alternative<std::string>(data); }
    bool IsArray() const noexcept { return std::holds_alternative<Array>(data); }
    bool IsObject() const noexcept { return std::holds_alternative<Object>(data); }

    bool AsBool(bool fallback = false) const noexcept {
        if (auto* b = std::get_if<bool>(&data)) {
            return *b;
        }
        return fallback;
    }

    int64_t AsInt64(int64_t fallback = 0) const noexcept {
        if (auto* v = std::get_if<int64_t>(&data)) {
            return *v;
        }
        if (auto* u = std::get_if<uint64_t>(&data)) {
            return static_cast<int64_t>(*u);
        }
        if (auto* d = std::get_if<double>(&data)) {
            return static_cast<int64_t>(*d);
        }
        return fallback;
    }

    uint64_t AsUInt64(uint64_t fallback = 0) const noexcept {
        if (auto* u = std::get_if<uint64_t>(&data)) {
            return *u;
        }
        if (auto* v = std::get_if<int64_t>(&data)) {
            return *v >= 0 ? static_cast<uint64_t>(*v) : fallback;
        }
        if (auto* d = std::get_if<double>(&data)) {
            return *d >= 0.0 ? static_cast<uint64_t>(*d) : fallback;
        }
        return fallback;
    }

    uint32_t AsUInt32(uint32_t fallback = 0) const noexcept {
        return static_cast<uint32_t>(AsUInt64(fallback));
    }

    std::string const& AsString() const noexcept {
        static const std::string empty;
        if (auto* s = std::get_if<std::string>(&data)) {
            return *s;
        }
        return empty;
    }

    Array const& AsArray() const noexcept {
        static const Array empty;
        if (auto* a = std::get_if<Array>(&data)) {
            return *a;
        }
        return empty;
    }

    Object const& AsObject() const noexcept {
        static const Object empty;
        if (auto* o = std::get_if<Object>(&data)) {
            return *o;
        }
        return empty;
    }

    Value const* Get(std::string_view key) const noexcept {
        auto const* obj = std::get_if<Object>(&data);
        if (!obj) {
            return nullptr;
        }
        auto it = obj->find(key);
        return it == obj->end() ? nullptr : &it->second;
    }
};

namespace detail {

inline void AppendUtf8(std::string& out, uint32_t cp) {
    if (cp <= 0x7Fu) {
        out.push_back(static_cast<char>(cp));
    } else if (cp <= 0x7FFu) {
        out.push_back(static_cast<char>(0xC0u | (cp >> 6)));
        out.push_back(static_cast<char>(0x80u | (cp & 0x3Fu)));
    } else if (cp <= 0xFFFFu) {
        out.push_back(static_cast<char>(0xE0u | (cp >> 12)));
        out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3Fu)));
        out.push_back(static_cast<char>(0x80u | (cp & 0x3Fu)));
    } else if (cp <= 0x10FFFFu) {
        out.push_back(static_cast<char>(0xF0u | (cp >> 18)));
        out.push_back(static_cast<char>(0x80u | ((cp >> 12) & 0x3Fu)));
        out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3Fu)));
        out.push_back(static_cast<char>(0x80u | (cp & 0x3Fu)));
    }
}

class Parser {
public:
    explicit Parser(std::string_view src) noexcept : m_src(src) {}

    bool ParseRoot(Value& out) {
        SkipWs();
        if (!ParseValue(out, 0)) {
            return false;
        }
        SkipWs();
        return m_pos == m_src.size();
    }

private:
    static constexpr int kMaxDepth = 64;
    std::string_view m_src;
    size_t m_pos = 0;

    void SkipWs() noexcept {
        while (m_pos < m_src.size()) {
            char c = m_src[m_pos];
            if (c == ' ' || c == '\t' || c == '\r' || c == '\n') {
                ++m_pos;
            } else {
                break;
            }
        }
    }

    bool Peek(char& c) noexcept {
        SkipWs();
        if (m_pos >= m_src.size()) {
            return false;
        }
        c = m_src[m_pos];
        return true;
    }

    bool ParseHex4(uint16_t& out) noexcept {
        if (m_pos + 4 > m_src.size()) {
            return false;
        }
        uint16_t v = 0;
        for (int i = 0; i < 4; ++i) {
            char c = m_src[m_pos++];
            uint16_t d = 0;
            if (c >= '0' && c <= '9') {
                d = static_cast<uint16_t>(c - '0');
            } else if (c >= 'a' && c <= 'f') {
                d = static_cast<uint16_t>(c - 'a' + 10);
            } else if (c >= 'A' && c <= 'F') {
                d = static_cast<uint16_t>(c - 'A' + 10);
            } else {
                return false;
            }
            v = static_cast<uint16_t>((v << 4) | d);
        }
        out = v;
        return true;
    }

    bool ParseString(std::string& out) {
        SkipWs();
        if (m_pos >= m_src.size() || m_src[m_pos] != '"') {
            return false;
        }
        ++m_pos;
        out.clear();
        while (m_pos < m_src.size()) {
            char c = m_src[m_pos++];
            if (c == '"') {
                return true;
            }
            if (static_cast<unsigned char>(c) < 0x20) {
                return false;
            }
            if (c != '\\') {
                out.push_back(c);
                continue;
            }
            if (m_pos >= m_src.size()) {
                return false;
            }
            char esc = m_src[m_pos++];
            switch (esc) {
            case '"': out.push_back('"'); break;
            case '\\': out.push_back('\\'); break;
            case '/': out.push_back('/'); break;
            case 'b': out.push_back('\b'); break;
            case 'f': out.push_back('\f'); break;
            case 'n': out.push_back('\n'); break;
            case 'r': out.push_back('\r'); break;
            case 't': out.push_back('\t'); break;
            case 'u': {
                uint16_t u1 = 0;
                if (!ParseHex4(u1)) {
                    return false;
                }
                if (u1 >= 0xD800u && u1 <= 0xDBFFu) {
                    if (m_pos + 2 > m_src.size() || m_src[m_pos] != '\\' || m_src[m_pos + 1] != 'u') {
                        return false;
                    }
                    m_pos += 2;
                    uint16_t u2 = 0;
                    if (!ParseHex4(u2) || u2 < 0xDC00u || u2 > 0xDFFFu) {
                        return false;
                    }
                    uint32_t cp = 0x10000u + ((static_cast<uint32_t>(u1) - 0xD800u) << 10) +
                                  (static_cast<uint32_t>(u2) - 0xDC00u);
                    AppendUtf8(out, cp);
                } else if (u1 >= 0xDC00u && u1 <= 0xDFFFu) {
                    return false;
                } else {
                    AppendUtf8(out, u1);
                }
                break;
            }
            default:
                return false;
            }
        }
        return false;
    }

    bool ParseNumber(Value& out) {
        size_t start = m_pos;
        bool isNeg = false;
        if (m_src[m_pos] == '-') {
            isNeg = true;
            ++m_pos;
            if (m_pos >= m_src.size()) {
                return false;
            }
        }
        if (m_src[m_pos] == '0') {
            ++m_pos;
        } else if (m_src[m_pos] >= '1' && m_src[m_pos] <= '9') {
            while (m_pos < m_src.size() && m_src[m_pos] >= '0' && m_src[m_pos] <= '9') {
                ++m_pos;
            }
        } else {
            return false;
        }

        bool isFloat = false;
        if (m_pos < m_src.size() && m_src[m_pos] == '.') {
            isFloat = true;
            ++m_pos;
            if (m_pos >= m_src.size() || m_src[m_pos] < '0' || m_src[m_pos] > '9') {
                return false;
            }
            while (m_pos < m_src.size() && m_src[m_pos] >= '0' && m_src[m_pos] <= '9') {
                ++m_pos;
            }
        }
        if (m_pos < m_src.size() && (m_src[m_pos] == 'e' || m_src[m_pos] == 'E')) {
            isFloat = true;
            ++m_pos;
            if (m_pos < m_src.size() && (m_src[m_pos] == '+' || m_src[m_pos] == '-')) {
                ++m_pos;
            }
            if (m_pos >= m_src.size() || m_src[m_pos] < '0' || m_src[m_pos] > '9') {
                return false;
            }
            while (m_pos < m_src.size() && m_src[m_pos] >= '0' && m_src[m_pos] <= '9') {
                ++m_pos;
            }
        }

        std::string token(m_src.substr(start, m_pos - start));
        try {
            if (isFloat) {
                out.data = std::stod(token);
            } else if (isNeg) {
                out.data = static_cast<int64_t>(std::stoll(token));
            } else {
                out.data = static_cast<uint64_t>(std::stoull(token));
            }
        } catch (...) {
            return false;
        }
        return true;
    }

    bool ParseValue(Value& out, int depth) {
        if (depth > kMaxDepth) {
            return false;
        }
        char c = 0;
        if (!Peek(c)) {
            return false;
        }
        if (c == '"') {
            std::string s;
            if (!ParseString(s)) {
                return false;
            }
            out.data = std::move(s);
            return true;
        }
        if (c == '{') {
            ++m_pos;
            Object obj;
            if (!Peek(c)) {
                return false;
            }
            if (c == '}') {
                ++m_pos;
                out.data = std::move(obj);
                return true;
            }
            while (true) {
                std::string key;
                if (!ParseString(key)) {
                    return false;
                }
                if (!Peek(c) || c != ':') {
                    return false;
                }
                ++m_pos;
                Value val;
                if (!ParseValue(val, depth + 1)) {
                    return false;
                }
                obj.insert_or_assign(std::move(key), std::move(val));
                if (!Peek(c)) {
                    return false;
                }
                if (c == ',') {
                    ++m_pos;
                    continue;
                }
                if (c == '}') {
                    ++m_pos;
                    out.data = std::move(obj);
                    return true;
                }
                return false;
            }
        }
        if (c == '[') {
            ++m_pos;
            Array arr;
            if (!Peek(c)) {
                return false;
            }
            if (c == ']') {
                ++m_pos;
                out.data = std::move(arr);
                return true;
            }
            while (true) {
                Value item;
                if (!ParseValue(item, depth + 1)) {
                    return false;
                }
                arr.push_back(std::move(item));
                if (!Peek(c)) {
                    return false;
                }
                if (c == ',') {
                    ++m_pos;
                    continue;
                }
                if (c == ']') {
                    ++m_pos;
                    out.data = std::move(arr);
                    return true;
                }
                return false;
            }
        }
        if (c == 't' && m_src.substr(m_pos, 4) == "true") {
            m_pos += 4;
            out.data = true;
            return true;
        }
        if (c == 'f' && m_src.substr(m_pos, 5) == "false") {
            m_pos += 5;
            out.data = false;
            return true;
        }
        if (c == 'n' && m_src.substr(m_pos, 4) == "null") {
            m_pos += 4;
            out.data = nullptr;
            return true;
        }
        if (c == '-' || (c >= '0' && c <= '9')) {
            return ParseNumber(out);
        }
        return false;
    }
};

} // namespace detail

inline bool Parse(std::string_view src, Value& out) {
    detail::Parser p(src);
    return p.ParseRoot(out);
}

inline std::wstring Utf8ToWide(std::string_view utf8) {
    if (utf8.empty()) {
        return {};
    }
    const int needed = MultiByteToWideChar(CP_UTF8, 0, utf8.data(), static_cast<int>(utf8.size()), nullptr, 0);
    if (needed <= 0) {
        return {};
    }
    std::wstring out(static_cast<size_t>(needed), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, utf8.data(), static_cast<int>(utf8.size()), out.data(), needed);
    return out;
}

inline winrt::hstring Utf8ToHstring(std::string_view utf8) {
    return winrt::hstring(Utf8ToWide(utf8));
}

inline std::string WideToUtf8(std::wstring_view wide) {
    if (wide.empty()) {
        return {};
    }
    const int needed = WideCharToMultiByte(CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()), nullptr, 0, nullptr, nullptr);
    if (needed <= 0) {
        return {};
    }
    std::string out(static_cast<size_t>(needed), '\0');
    WideCharToMultiByte(CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()), out.data(), needed, nullptr, nullptr);
    return out;
}

} // namespace sj::json
