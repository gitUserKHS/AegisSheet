#include "io/xlsx.hpp"

#include "core/formula.hpp"
#include "security/safe_io.hpp"

#include <algorithm>
#include <array>
#include <cctype>
#include <charconv>
#include <cmath>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <functional>
#include <map>
#include <set>
#include <sstream>
#include <stdexcept>
#include <unordered_map>

namespace aegis::io {

// ============================================================================
// CRC-32 (IEEE 802.3, as used by ZIP)
// ============================================================================
uint32_t crc32(std::span<const uint8_t> data) {
    static const auto table = [] {
        std::array<uint32_t, 256> t{};
        for (uint32_t i = 0; i < 256; ++i) {
            uint32_t c = i;
            for (int k = 0; k < 8; ++k) c = (c & 1) ? (0xEDB88320U ^ (c >> 1)) : (c >> 1);
            t[i] = c;
        }
        return t;
    }();
    uint32_t c = 0xFFFFFFFFU;
    for (uint8_t b : data) c = table[(c ^ b) & 0xFF] ^ (c >> 8);
    return c ^ 0xFFFFFFFFU;
}

// ============================================================================
// DEFLATE decoder (RFC 1951) - bounded output, every read is range-checked
// ============================================================================
namespace {

class Inflater {
public:
    Inflater(std::span<const uint8_t> in, size_t max_out) : in_(in), max_out_(max_out) {}

    bool run(std::vector<uint8_t>& out, std::string& err) {
        try {
            int last = 0;
            do {
                last = bits(1);
                int type = bits(2);
                if (type == 0) stored(out);
                else if (type == 1) fixed(out);
                else if (type == 2) dynamic(out);
                else throw std::runtime_error("invalid DEFLATE block type");
            } while (!last);
            return true;
        } catch (const std::exception& e) {
            err = e.what();
            return false;
        }
    }

private:
    struct Huffman {
        std::array<int16_t, 16> count{};
        std::array<int16_t, 320> symbol{};
    };

    std::span<const uint8_t> in_;
    size_t pos_ = 0;
    uint32_t bitbuf_ = 0;
    int bitcnt_ = 0;
    size_t max_out_;

    int bits(int need) {
        uint32_t val = bitbuf_;
        while (bitcnt_ < need) {
            if (pos_ >= in_.size()) throw std::runtime_error("truncated DEFLATE stream");
            val |= static_cast<uint32_t>(in_[pos_++]) << bitcnt_;
            bitcnt_ += 8;
        }
        bitbuf_ = val >> need;
        bitcnt_ -= need;
        return static_cast<int>(val & ((1U << need) - 1U));
    }

    void put(std::vector<uint8_t>& out, uint8_t b) {
        if (out.size() >= max_out_) throw std::runtime_error("decompressed size exceeds limit (zip bomb guard)");
        out.push_back(b);
    }

    void stored(std::vector<uint8_t>& out) {
        bitbuf_ = 0;
        bitcnt_ = 0;
        if (pos_ + 4 > in_.size()) throw std::runtime_error("truncated stored block");
        unsigned len = in_[pos_] | (in_[pos_ + 1] << 8);
        unsigned nlen = in_[pos_ + 2] | (in_[pos_ + 3] << 8);
        pos_ += 4;
        if (len != (~nlen & 0xFFFFU)) throw std::runtime_error("stored block length mismatch");
        if (pos_ + len > in_.size()) throw std::runtime_error("truncated stored block data");
        for (unsigned i = 0; i < len; ++i) put(out, in_[pos_++]);
    }

    static int construct(Huffman& h, const int16_t* length, int n) {
        h.count.fill(0);
        for (int s = 0; s < n; ++s) h.count[static_cast<size_t>(length[s])]++;
        if (h.count[0] == n) return 0;
        int left = 1;
        for (int len = 1; len <= 15; ++len) {
            left <<= 1;
            left -= h.count[static_cast<size_t>(len)];
            if (left < 0) return left; // over-subscribed
        }
        std::array<int16_t, 16> offs{};
        offs[1] = 0;
        for (int len = 1; len < 15; ++len) offs[static_cast<size_t>(len + 1)] = static_cast<int16_t>(offs[static_cast<size_t>(len)] + h.count[static_cast<size_t>(len)]);
        for (int s = 0; s < n; ++s) {
            if (length[s] != 0) h.symbol[static_cast<size_t>(offs[static_cast<size_t>(length[s])]++)] = static_cast<int16_t>(s);
        }
        return left;
    }

    int decode(const Huffman& h) {
        int code = 0, first = 0, index = 0;
        for (int len = 1; len <= 15; ++len) {
            code |= bits(1);
            int count = h.count[static_cast<size_t>(len)];
            if (code - count < first) return h.symbol[static_cast<size_t>(index + (code - first))];
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        throw std::runtime_error("invalid Huffman code");
    }

    void codes(std::vector<uint8_t>& out, const Huffman& lencode, const Huffman& distcode) {
        static constexpr int16_t lbase[29] = {3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31,
                                              35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258};
        static constexpr int16_t lext[29] = {0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2,
                                             3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0};
        static constexpr int16_t dbase[30] = {1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193,
                                              257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
                                              8193, 12289, 16385, 24577};
        static constexpr int16_t dext[30] = {0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6,
                                             7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13};
        while (true) {
            int symbol = decode(lencode);
            if (symbol < 0) throw std::runtime_error("invalid literal/length symbol");
            if (symbol < 256) {
                put(out, static_cast<uint8_t>(symbol));
                continue;
            }
            if (symbol == 256) return;
            symbol -= 257;
            if (symbol >= 29) throw std::runtime_error("invalid length symbol");
            int len = lbase[symbol] + bits(lext[symbol]);
            int dsym = decode(distcode);
            if (dsym < 0 || dsym >= 30) throw std::runtime_error("invalid distance symbol");
            size_t dist = static_cast<size_t>(dbase[dsym] + bits(dext[dsym]));
            if (dist > out.size()) throw std::runtime_error("distance too far back");
            for (int k = 0; k < len; ++k) put(out, out[out.size() - dist]);
        }
    }

    struct FixedTables {
        Huffman lencode;
        Huffman distcode;
    };

    static FixedTables build_fixed() {
        FixedTables t;
        std::array<int16_t, 320> lengths{};
        int s = 0;
        for (; s < 144; ++s) lengths[static_cast<size_t>(s)] = 8;
        for (; s < 256; ++s) lengths[static_cast<size_t>(s)] = 9;
        for (; s < 280; ++s) lengths[static_cast<size_t>(s)] = 7;
        for (; s < 288; ++s) lengths[static_cast<size_t>(s)] = 8;
        construct(t.lencode, lengths.data(), 288);
        for (s = 0; s < 30; ++s) lengths[static_cast<size_t>(s)] = 5;
        construct(t.distcode, lengths.data(), 30);
        return t;
    }

    void fixed(std::vector<uint8_t>& out) {
        static const FixedTables tables = build_fixed(); // thread-safe magic static
        codes(out, tables.lencode, tables.distcode);
    }

    void dynamic(std::vector<uint8_t>& out) {
        static constexpr int16_t order[19] = {16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15};
        std::array<int16_t, 320> lengths{};
        int nlen = bits(5) + 257;
        int ndist = bits(5) + 1;
        int ncode = bits(4) + 4;
        if (nlen > 286 || ndist > 30) throw std::runtime_error("bad dynamic block counts");
        int index = 0;
        for (; index < ncode; ++index) lengths[static_cast<size_t>(order[index])] = static_cast<int16_t>(bits(3));
        for (; index < 19; ++index) lengths[static_cast<size_t>(order[index])] = 0;
        Huffman lencode, distcode;
        if (construct(lencode, lengths.data(), 19) != 0) throw std::runtime_error("incomplete code-length code");
        index = 0;
        while (index < nlen + ndist) {
            int symbol = decode(lencode);
            if (symbol < 16) {
                lengths[static_cast<size_t>(index++)] = static_cast<int16_t>(symbol);
                continue;
            }
            int16_t len = 0;
            int rep = 0;
            if (symbol == 16) {
                if (index == 0) throw std::runtime_error("repeat with no first length");
                len = lengths[static_cast<size_t>(index - 1)];
                rep = 3 + bits(2);
            } else if (symbol == 17) {
                rep = 3 + bits(3);
            } else {
                rep = 11 + bits(7);
            }
            if (index + rep > nlen + ndist) throw std::runtime_error("too many lengths");
            while (rep--) lengths[static_cast<size_t>(index++)] = len;
        }
        if (lengths[256] == 0) throw std::runtime_error("no end-of-block code");
        int err = construct(lencode, lengths.data(), nlen);
        if (err < 0 || (err > 0 && nlen - lencode.count[0] != 1)) throw std::runtime_error("bad literal/length code");
        err = construct(distcode, lengths.data() + nlen, ndist);
        if (err < 0 || (err > 0 && ndist - distcode.count[0] != 1)) throw std::runtime_error("bad distance code");
        codes(out, lencode, distcode);
    }
};

} // namespace

std::optional<std::vector<uint8_t>> inflate_raw(std::span<const uint8_t> in, size_t max_out, std::string* err) {
    std::vector<uint8_t> out;
    out.reserve(std::min<size_t>(max_out, in.size() * 4 + 64));
    Inflater inf(in, max_out);
    std::string e;
    if (!inf.run(out, e)) {
        if (err) *err = e;
        return std::nullopt;
    }
    return out;
}

namespace {

// ============================================================================
// ZIP container
// ============================================================================
uint16_t rd16(std::span<const uint8_t> d, size_t p) {
    return static_cast<uint16_t>(d[p] | (d[p + 1] << 8));
}
uint32_t rd32(std::span<const uint8_t> d, size_t p) {
    return static_cast<uint32_t>(d[p]) | (static_cast<uint32_t>(d[p + 1]) << 8) |
           (static_cast<uint32_t>(d[p + 2]) << 16) | (static_cast<uint32_t>(d[p + 3]) << 24);
}

struct ZipEntry {
    std::string name;
    uint16_t method = 0;
    uint32_t crc = 0;
    uint64_t comp_size = 0;
    uint64_t uncomp_size = 0;
    uint64_t local_offset = 0;
};

class ZipReader {
public:
    bool open(std::span<const uint8_t> data, std::string& err) {
        data_ = data;
        if (data.size() < 22) { err = "Not a ZIP archive"; return false; }
        size_t eocd = std::string::npos;
        const size_t min_pos = data.size() > 65557 ? data.size() - 65557 : 0;
        for (size_t p = data.size() - 22 + 1; p-- > min_pos;) {
            if (rd32(data, p) == 0x06054B50U) { eocd = p; break; }
        }
        if (eocd == std::string::npos) { err = "ZIP end-of-central-directory not found (not an .xlsx?)"; return false; }
        uint16_t count = rd16(data, eocd + 10);
        uint32_t cd_size = rd32(data, eocd + 12);
        uint32_t cd_off = rd32(data, eocd + 16);
        if (static_cast<uint64_t>(cd_off) + cd_size > data.size()) { err = "Corrupt ZIP central directory"; return false; }
        size_t p = cd_off;
        for (uint16_t i = 0; i < count; ++i) {
            if (p + 46 > data.size() || rd32(data, p) != 0x02014B50U) { err = "Corrupt ZIP central directory entry"; return false; }
            ZipEntry e;
            e.method = rd16(data, p + 10);
            e.crc = rd32(data, p + 16);
            e.comp_size = rd32(data, p + 20);
            e.uncomp_size = rd32(data, p + 24);
            uint16_t nlen = rd16(data, p + 28);
            uint16_t xlen = rd16(data, p + 30);
            uint16_t clen = rd16(data, p + 32);
            e.local_offset = rd32(data, p + 42);
            if (p + 46 + nlen + xlen + clen > data.size()) { err = "Corrupt ZIP entry name"; return false; }
            e.name.assign(reinterpret_cast<const char*>(data.data() + p + 46), nlen);
            std::replace(e.name.begin(), e.name.end(), '\\', '/');
            entries_[ascii_lower(e.name)] = e;
            p += 46 + nlen + xlen + clen;
        }
        return true;
    }

    [[nodiscard]] bool has(const std::string& name) const { return entries_.count(ascii_lower(name)) > 0; }

    std::optional<std::string> read(const std::string& name, uint64_t max_bytes, std::string& err) const {
        auto it = entries_.find(ascii_lower(name));
        if (it == entries_.end()) { err = "Missing part: " + name; return std::nullopt; }
        const ZipEntry& e = it->second;
        if (e.local_offset + 30 > data_.size() || rd32(data_, static_cast<size_t>(e.local_offset)) != 0x04034B50U) {
            err = "Corrupt local header: " + name;
            return std::nullopt;
        }
        size_t lp = static_cast<size_t>(e.local_offset);
        size_t start = lp + 30 + rd16(data_, lp + 26) + rd16(data_, lp + 28);
        if (start + e.comp_size > data_.size()) { err = "Truncated ZIP data: " + name; return std::nullopt; }
        auto comp = data_.subspan(start, static_cast<size_t>(e.comp_size));
        std::vector<uint8_t> bytes;
        if (e.method == 0) {
            if (e.comp_size > max_bytes) { err = "Part too large: " + name; return std::nullopt; }
            bytes.assign(comp.begin(), comp.end());
        } else if (e.method == 8) {
            std::string ierr;
            auto out = inflate_raw(comp, static_cast<size_t>(std::min<uint64_t>(max_bytes, std::max<uint64_t>(e.uncomp_size, 1) + 16)), &ierr);
            if (!out) { err = "DEFLATE error in " + name + ": " + ierr; return std::nullopt; }
            bytes = std::move(*out);
        } else {
            err = "Unsupported ZIP compression method " + std::to_string(e.method) + " in " + name;
            return std::nullopt;
        }
        if (crc32(bytes) != e.crc) { err = "CRC mismatch in " + name; return std::nullopt; }
        return std::string(bytes.begin(), bytes.end());
    }

private:
    std::span<const uint8_t> data_;
    std::map<std::string, ZipEntry> entries_;
};

class ZipWriter {
public:
    void add(const std::string& name, const std::string& content) {
        Entry e;
        e.name = name;
        e.offset = buf_.size();
        std::span<const uint8_t> bytes(reinterpret_cast<const uint8_t*>(content.data()), content.size());
        e.crc = crc32(bytes);
        e.size = static_cast<uint32_t>(content.size());
        put32(0x04034B50U);
        put16(20); put16(0x0800); put16(0); // version, flags (UTF-8 names), method: stored
        put16(0); put16(0x21);                // time/date (1980-01-01)
        put32(e.crc); put32(e.size); put32(e.size);
        put16(static_cast<uint16_t>(name.size())); put16(0);
        buf_.insert(buf_.end(), name.begin(), name.end());
        buf_.insert(buf_.end(), content.begin(), content.end());
        entries_.push_back(std::move(e));
    }

    std::vector<uint8_t> finish() {
        const size_t cd_start = buf_.size();
        for (const auto& e : entries_) {
            put32(0x02014B50U);
            put16(20); put16(20); put16(0x0800); put16(0);
            put16(0); put16(0x21);
            put32(e.crc); put32(e.size); put32(e.size);
            put16(static_cast<uint16_t>(e.name.size())); put16(0); put16(0);
            put16(0); put16(0); put32(0);
            put32(static_cast<uint32_t>(e.offset));
            buf_.insert(buf_.end(), e.name.begin(), e.name.end());
        }
        const size_t cd_size = buf_.size() - cd_start;
        put32(0x06054B50U);
        put16(0); put16(0);
        put16(static_cast<uint16_t>(entries_.size())); put16(static_cast<uint16_t>(entries_.size()));
        put32(static_cast<uint32_t>(cd_size)); put32(static_cast<uint32_t>(cd_start));
        put16(0);
        return std::move(buf_);
    }

    [[nodiscard]] size_t size() const { return buf_.size(); }

private:
    struct Entry {
        std::string name;
        size_t offset = 0;
        uint32_t crc = 0;
        uint32_t size = 0;
    };
    std::vector<uint8_t> buf_;
    std::vector<Entry> entries_;
    void put16(uint16_t v) { buf_.push_back(static_cast<uint8_t>(v)); buf_.push_back(static_cast<uint8_t>(v >> 8)); }
    void put32(uint32_t v) { put16(static_cast<uint16_t>(v)); put16(static_cast<uint16_t>(v >> 16)); }
};

// ============================================================================
// Minimal SAX XML parser (no DTD support at all -> XXE impossible by construction)
// ============================================================================
struct XmlAttr {
    std::string name;
    std::string value;
};
using XmlAttrs = std::vector<XmlAttr>;

std::string_view local_name(std::string_view qname) {
    size_t c = qname.find(':');
    return c == std::string_view::npos ? qname : qname.substr(c + 1);
}

void append_utf8(std::string& out, uint32_t cp) {
    std::u32string one(1, static_cast<char32_t>(cp));
    out += u32_to_utf8(one);
}

std::string xml_unescape(std::string_view s) {
    std::string out;
    out.reserve(s.size());
    for (size_t i = 0; i < s.size(); ++i) {
        if (s[i] != '&') {
            out.push_back(s[i]);
            continue;
        }
        size_t semi = s.find(';', i);
        if (semi == std::string_view::npos || semi - i > 10) {
            out.push_back('&');
            continue;
        }
        std::string_view ent = s.substr(i + 1, semi - i - 1);
        if (ent == "lt") out.push_back('<');
        else if (ent == "gt") out.push_back('>');
        else if (ent == "amp") out.push_back('&');
        else if (ent == "quot") out.push_back('"');
        else if (ent == "apos") out.push_back('\'');
        else if (!ent.empty() && ent[0] == '#') {
            uint32_t cp = 0;
            const bool hex = ent.size() > 1 && (ent[1] == 'x' || ent[1] == 'X');
            std::string_view digits = ent.substr(hex ? 2 : 1);
            auto [p, ec] = std::from_chars(digits.data(), digits.data() + digits.size(), cp, hex ? 16 : 10);
            if (ec == std::errc{} && cp > 0 && cp <= 0x10FFFF) append_utf8(out, cp);
        } else {
            out.append(s.substr(i, semi - i + 1));
        }
        i = semi;
    }
    return out;
}

// OOXML escapes characters that XML cannot carry as _xHHHH_
std::string ooxml_unescape(std::string_view s) {
    if (s.find("_x") == std::string_view::npos) return std::string(s);
    std::string out;
    for (size_t i = 0; i < s.size(); ++i) {
        if (s[i] == '_' && i + 6 < s.size() && s[i + 1] == 'x' && s[i + 6] == '_') {
            uint32_t cp = 0;
            auto [p, ec] = std::from_chars(s.data() + i + 2, s.data() + i + 6, cp, 16);
            if (ec == std::errc{} && p == s.data() + i + 6) {
                if (cp != 0x0D) append_utf8(out, cp); // drop CR of CRLF pairs
                i += 6;
                continue;
            }
        }
        out.push_back(s[i]);
    }
    return out;
}

struct SaxHandler {
    std::function<void(std::string_view name, const XmlAttrs& attrs, bool self_closing)> on_start;
    std::function<void(std::string_view name)> on_end;
    std::function<void(std::string_view text)> on_text; // raw (still escaped) text
};

bool sax_parse(std::string_view xml, const SaxHandler& h, std::string& err) {
    size_t i = 0;
    const size_t n = xml.size();
    while (i < n) {
        if (xml[i] != '<') {
            size_t j = xml.find('<', i);
            if (j == std::string_view::npos) j = n;
            if (h.on_text) h.on_text(xml.substr(i, j - i));
            i = j;
            continue;
        }
        if (xml.compare(i, 4, "<!--") == 0) {
            size_t j = xml.find("-->", i + 4);
            if (j == std::string_view::npos) { err = "Unterminated XML comment"; return false; }
            i = j + 3;
            continue;
        }
        if (xml.compare(i, 9, "<![CDATA[") == 0) {
            size_t j = xml.find("]]>", i + 9);
            if (j == std::string_view::npos) { err = "Unterminated CDATA"; return false; }
            if (h.on_text) {
                // CDATA content is literal: escape '&' so the common unescape path is a no-op
                std::string lit;
                for (char ch : xml.substr(i + 9, j - i - 9)) {
                    if (ch == '&') lit += "&amp;";
                    else lit.push_back(ch);
                }
                h.on_text(lit);
            }
            i = j + 3;
            continue;
        }
        if (xml.compare(i, 2, "<?") == 0) {
            size_t j = xml.find("?>", i + 2);
            if (j == std::string_view::npos) { err = "Unterminated processing instruction"; return false; }
            i = j + 2;
            continue;
        }
        if (xml.compare(i, 2, "<!") == 0) {
            err = "DTD / entity declarations are not allowed (XXE protection)";
            return false;
        }
        if (xml.compare(i, 2, "</") == 0) {
            size_t j = xml.find('>', i + 2);
            if (j == std::string_view::npos) { err = "Unterminated end tag"; return false; }
            std::string_view name = trim_sv(xml.substr(i + 2, j - i - 2));
            if (h.on_end) h.on_end(local_name(name));
            i = j + 1;
            continue;
        }
        // Start tag
        size_t j = i + 1;
        while (j < n && !std::isspace(static_cast<unsigned char>(xml[j])) && xml[j] != '>' && xml[j] != '/') ++j;
        std::string_view name = xml.substr(i + 1, j - i - 1);
        XmlAttrs attrs;
        bool self_closing = false;
        while (true) {
            while (j < n && std::isspace(static_cast<unsigned char>(xml[j]))) ++j;
            if (j >= n) { err = "Unterminated start tag"; return false; }
            if (xml[j] == '>') { ++j; break; }
            if (xml[j] == '/' && j + 1 < n && xml[j + 1] == '>') { self_closing = true; j += 2; break; }
            size_t an = j;
            while (j < n && xml[j] != '=' && !std::isspace(static_cast<unsigned char>(xml[j])) && xml[j] != '>') ++j;
            std::string_view aname = xml.substr(an, j - an);
            while (j < n && std::isspace(static_cast<unsigned char>(xml[j]))) ++j;
            if (j >= n || xml[j] != '=') { err = "Malformed attribute"; return false; }
            ++j;
            while (j < n && std::isspace(static_cast<unsigned char>(xml[j]))) ++j;
            if (j >= n || (xml[j] != '"' && xml[j] != '\'')) { err = "Unquoted attribute"; return false; }
            char q = xml[j++];
            size_t vs = j;
            while (j < n && xml[j] != q) ++j;
            if (j >= n) { err = "Unterminated attribute value"; return false; }
            attrs.push_back(XmlAttr{std::string(local_name(aname)), xml_unescape(xml.substr(vs, j - vs))});
            ++j;
        }
        std::string_view lname = local_name(name);
        if (h.on_start) h.on_start(lname, attrs, self_closing);
        if (self_closing && h.on_end) h.on_end(lname);
        i = j;
    }
    return true;
}

const std::string* attr(const XmlAttrs& a, std::string_view name) {
    for (const auto& x : a) {
        if (x.name == name) return &x.value;
    }
    return nullptr;
}

std::string xml_escape(std::string_view s, bool attr_mode = false) {
    std::string out;
    out.reserve(s.size() + 8);
    for (char ch : s) {
        unsigned char u = static_cast<unsigned char>(ch);
        switch (ch) {
            case '&': out += "&amp;"; break;
            case '<': out += "&lt;"; break;
            case '>': out += "&gt;"; break;
            case '"': out += attr_mode ? "&quot;" : "\""; break;
            default:
                if (u < 0x20 && ch != '\t' && ch != '\n' && ch != '\r') {
                    char buf[16];
                    std::snprintf(buf, sizeof(buf), "_x%04X_", u);
                    out += buf;
                } else {
                    out.push_back(ch);
                }
        }
    }
    return out;
}

std::string resolve_part(const std::string& base_dir, const std::string& target) {
    if (!target.empty() && target[0] == '/') return target.substr(1);
    std::vector<std::string> parts;
    std::stringstream ss(base_dir + target);
    std::string seg;
    while (std::getline(ss, seg, '/')) {
        if (seg.empty() || seg == ".") continue;
        if (seg == "..") {
            if (!parts.empty()) parts.pop_back();
            continue;
        }
        parts.push_back(seg);
    }
    std::string out;
    for (size_t i = 0; i < parts.size(); ++i) {
        if (i) out += "/";
        out += parts[i];
    }
    return out;
}

bool is_date_format_code(std::string_view code) {
    bool in_quote = false;
    bool in_bracket = false;
    bool has_date = false;
    for (size_t i = 0; i < code.size(); ++i) {
        char c = code[i];
        if (in_quote) { if (c == '"') in_quote = false; continue; }
        if (in_bracket) { if (c == ']') in_bracket = false; continue; }
        if (c == '"') { in_quote = true; continue; }
        if (c == '[') { in_bracket = true; continue; }
        if (c == '\\' || c == '_' || c == '*') { ++i; continue; }
        char l = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
        if (l == 'y' || l == 'd') has_date = true;
        if (l == 'm' && i + 1 < code.size() && std::tolower(static_cast<unsigned char>(code[i + 1])) == 'm' && !has_date) {
            // "mm" alone is ambiguous (minutes); only a date if y/d also appear
        }
    }
    return has_date;
}

// Removes Excel's file-format-only function prefixes (_xlfn.XLOOKUP -> XLOOKUP) outside strings
std::string formula_from_ooxml(std::string_view f) {
    std::string out;
    out.reserve(f.size());
    bool in_str = false;
    for (size_t i = 0; i < f.size(); ++i) {
        char c = f[i];
        if (c == '"') in_str = !in_str;
        if (!in_str && c == '_' && i + 6 <= f.size()) {
            std::string pre = ascii_lower(f.substr(i, 6));
            if (pre == "_xlfn." || pre == "_xlws.") {
                i += 5;
                continue;
            }
        }
        out.push_back(c);
    }
    return out;
}

// Number formats like  General" kg"  /  0.00" KRW"  carry an AegisSheet unit back in
std::optional<Unit> unit_from_format_code(std::string_view code) {
    size_t q1 = code.find('"');
    if (q1 == std::string_view::npos) return std::nullopt;
    size_t q2 = code.find('"', q1 + 1);
    if (q2 == std::string_view::npos) return std::nullopt;
    std::string_view inner = trim_sv(code.substr(q1 + 1, q2 - q1 - 1));
    std::string_view before = trim_sv(code.substr(0, q1));
    if (inner.empty() || before.empty()) return std::nullopt;
    if (!(ascii_upper(before) == "GENERAL" || before.find_first_not_of("0#,.") == std::string_view::npos)) return std::nullopt;
    auto u = Unit::parse(inner);
    if (!u || u->is_empty()) return std::nullopt;
    return u;
}

bool is_builtin_date_numfmt(int id) {
    return (id >= 14 && id <= 17) || id == 22 || (id >= 27 && id <= 31) || (id >= 34 && id <= 36) ||
           (id >= 50 && id <= 58);
}

uint32_t column_px_from_width(double w) {
    return static_cast<uint32_t>(std::clamp(std::lround(w * 7.0 + 5.0), 40L, 800L));
}

std::string unique_sheet_name(const Workbook& wb, std::string name) {
    name = std::string(trim_sv(name));
    if (name.empty()) name = "Sheet";
    if (!wb.get_sheet(name)) return name;
    for (int k = 2; k < 1000; ++k) {
        std::string cand = name + " (" + std::to_string(k) + ")";
        if (!wb.get_sheet(cand)) return cand;
    }
    return name + " (copy)";
}

std::string default_label(uint32_t idx) {
    std::string lbl = CellCoord{0, idx}.to_a1();
    while (!lbl.empty() && std::isdigit(static_cast<unsigned char>(lbl.back()))) lbl.pop_back();
    return lbl;
}

} // namespace

// ============================================================================
// Import
// ============================================================================
XlsxImportReport import_xlsx(Workbook& wb, std::span<const uint8_t> bytes, const XlsxImportOptions& opts) {
    XlsxImportReport rep;
    auto fail = [&](std::string e) {
        rep.ok = false;
        rep.error = std::move(e);
        return rep;
    };

    security::ZipSecurityOptions zopts;
    zopts.max_uncompressed_bytes = opts.max_uncompressed_bytes;
    zopts.max_compression_ratio = 250.0;
    zopts.max_entries = 10'000;
    auto zv = security::validate_zip_archive_safe(bytes, zopts);
    if (!zv.safe) return fail("Rejected by zero-trust ZIP check: " + zv.reason);

    ZipReader zip;
    std::string err;
    if (!zip.open(bytes, err)) return fail(err);
    uint64_t budget = opts.max_uncompressed_bytes;
    auto read_part = [&](const std::string& name) -> std::optional<std::string> {
        auto s = zip.read(name, budget, err);
        if (!s) return std::nullopt;
        budget -= std::min<uint64_t>(budget, s->size());
        auto xv = security::validate_xml_safe(*s);
        if (!xv.safe) {
            err = name + ": " + xv.reason;
            return std::nullopt;
        }
        return s;
    };

    // 1. Locate the workbook part through the package relationships
    std::string wb_path = "xl/workbook.xml";
    if (zip.has("_rels/.rels")) {
        if (auto rels = read_part("_rels/.rels")) {
            SaxHandler h;
            h.on_start = [&](std::string_view name, const XmlAttrs& a, bool) {
                if (name != "Relationship") return;
                const std::string* type = attr(a, "Type");
                const std::string* target = attr(a, "Target");
                // Every relationship URI contains ".../officeDocument/2006/...": match the suffix only
                const std::string_view suffix = "/relationships/officeDocument";
                if (type && target && type->size() >= suffix.size() &&
                    type->compare(type->size() - suffix.size(), suffix.size(), suffix) == 0) {
                    wb_path = resolve_part("", *target);
                }
            };
            sax_parse(*rels, h, err);
        }
    }
    auto wb_xml = read_part(wb_path);
    if (!wb_xml) return fail("Not an Excel workbook: " + err);
    const std::string wb_dir = wb_path.substr(0, wb_path.rfind('/') + 1);

    struct SheetRef {
        std::string name;
        std::string rid;
        bool hidden = false;
    };
    std::vector<SheetRef> sheet_refs;
    bool date1904 = false;
    {
        SaxHandler h;
        h.on_start = [&](std::string_view name, const XmlAttrs& a, bool) {
            if (name == "sheet") {
                SheetRef s;
                if (const auto* v = attr(a, "name")) s.name = *v;
                if (const auto* v = attr(a, "id")) s.rid = *v;
                if (const auto* v = attr(a, "state")) s.hidden = (*v != "visible");
                sheet_refs.push_back(std::move(s));
            } else if (name == "workbookPr") {
                if (const auto* v = attr(a, "date1904")) date1904 = (*v == "1" || *v == "true");
            }
        };
        if (!sax_parse(*wb_xml, h, err)) return fail("workbook.xml: " + err);
    }
    if (sheet_refs.empty()) return fail("Workbook contains no worksheets");

    std::map<std::string, std::string> rel_targets;
    std::map<std::string, std::string> rel_types;
    std::string shared_strings_path, styles_path;
    if (auto rels = read_part(wb_dir + "_rels/" + wb_path.substr(wb_dir.size()) + ".rels")) {
        SaxHandler h;
        h.on_start = [&](std::string_view name, const XmlAttrs& a, bool) {
            if (name != "Relationship") return;
            const std::string* id = attr(a, "Id");
            const std::string* type = attr(a, "Type");
            const std::string* target = attr(a, "Target");
            if (!id || !target) return;
            std::string path = resolve_part(wb_dir, *target);
            rel_targets[*id] = path;
            rel_types[*id] = type ? *type : "";
            if (type && type->find("/sharedStrings") != std::string::npos) shared_strings_path = path;
            if (type && type->find("/styles") != std::string::npos) styles_path = path;
        };
        sax_parse(*rels, h, err);
    }
    if (shared_strings_path.empty() && zip.has(wb_dir + "sharedStrings.xml")) shared_strings_path = wb_dir + "sharedStrings.xml";
    if (styles_path.empty() && zip.has(wb_dir + "styles.xml")) styles_path = wb_dir + "styles.xml";

    // 2. Shared strings (rich-text runs concatenated, phonetic guides skipped)
    std::vector<std::string> sst;
    if (!shared_strings_path.empty()) {
        auto xml = read_part(shared_strings_path);
        if (!xml) return fail(err);
        std::string cur;
        bool in_si = false, in_t = false;
        int rph_depth = 0;
        SaxHandler h;
        h.on_start = [&](std::string_view name, const XmlAttrs&, bool self_closing) {
            if (name == "si") { in_si = true; cur.clear(); }
            else if (name == "rPh") ++rph_depth;
            else if (name == "t" && in_si && rph_depth == 0 && !self_closing) in_t = true;
        };
        h.on_end = [&](std::string_view name) {
            if (name == "si") { sst.push_back(ooxml_unescape(cur)); in_si = false; }
            else if (name == "rPh") --rph_depth;
            else if (name == "t") in_t = false;
        };
        h.on_text = [&](std::string_view text) {
            if (in_t) cur += xml_unescape(text);
        };
        if (!sax_parse(*xml, h, err)) return fail("sharedStrings.xml: " + err);
    }

    // 3. Styles -> which cell formats are dates
    std::vector<bool> xf_is_date;
    std::vector<std::optional<Unit>> xf_unit;
    if (!styles_path.empty()) {
        if (auto xml = read_part(styles_path)) {
            std::map<int, std::string> custom;
            bool in_cell_xfs = false;
            SaxHandler h;
            h.on_start = [&](std::string_view name, const XmlAttrs& a, bool) {
                if (name == "numFmt") {
                    const std::string* id = attr(a, "numFmtId");
                    const std::string* code = attr(a, "formatCode");
                    if (id && code) custom[std::atoi(id->c_str())] = *code;
                } else if (name == "cellXfs") {
                    in_cell_xfs = true;
                } else if (name == "xf" && in_cell_xfs) {
                    int id = 0;
                    if (const std::string* v = attr(a, "numFmtId")) id = std::atoi(v->c_str());
                    bool is_date = is_builtin_date_numfmt(id);
                    std::optional<Unit> unit;
                    if (auto it = custom.find(id); it != custom.end()) {
                        is_date = is_date_format_code(it->second);
                        if (!is_date) unit = unit_from_format_code(it->second);
                    }
                    xf_is_date.push_back(is_date);
                    xf_unit.push_back(std::move(unit));
                }
            };
            h.on_end = [&](std::string_view name) {
                if (name == "cellXfs") in_cell_xfs = false;
            };
            sax_parse(*xml, h, err);
        }
    }

    // 4. Worksheets
    uint64_t total_cells = 0;
    for (const auto& sref : sheet_refs) {
        auto rt = rel_targets.find(sref.rid);
        if (rt == rel_targets.end()) {
            rep.warnings.push_back("Skipped sheet '" + sref.name + "' (missing relationship)");
            continue;
        }
        if (rel_types[sref.rid].find("/worksheet") == std::string::npos) {
            rep.warnings.push_back("Skipped non-worksheet '" + sref.name + "' (chart sheet / macro sheet)");
            continue;
        }
        auto xml = read_part(rt->second);
        if (!xml) return fail(err);

        const std::string sheet_name = unique_sheet_name(wb, sref.name);
        if (!wb.create_sheet(sheet_name, {})) return fail("Could not create sheet '" + sheet_name + "'");
        Sheet* sh = wb.get_sheet(sheet_name);
        rep.sheets.push_back(sheet_name);

        auto ensure_cols = [&](uint32_t col) {
            while (sh->columns.size() <= col) {
                uint32_t idx = static_cast<uint32_t>(sh->columns.size());
                sh->columns.emplace_back(ColumnSchema{default_label(idx), StrongType::Any, Unit{}, false, "", 110});
            }
        };

        struct SharedFormula {
            std::string text;
            CellCoord origin;
        };
        std::unordered_map<std::string, SharedFormula> shared;
        std::map<uint32_t, uint32_t> widths;

        // Per-cell state
        CellCoord cur{};
        uint64_t row_cursor = 0;
        uint32_t col_cursor = 0;
        std::string c_type, v_text, f_text, is_text;
        std::string f_kind, f_si;
        int style = 0;
        bool has_f = false, in_v = false, in_f = false, in_is = false, in_is_t = false, in_c = false;
        int rph_depth = 0;
        uint64_t max_row = 0;
        bool limit_hit = false;

        auto commit_cell = [&]() {
            if (limit_hit) return;
            if (++total_cells > opts.max_cells) {
                limit_hit = true;
                return;
            }
            ensure_cols(cur.col);
            Column& col = sh->columns[cur.col];

            std::string formula;
            if (has_f && opts.keep_formulas) {
                if (!f_text.empty()) {
                    formula = xml_unescape(f_text);
                    if (f_kind == "shared" && !f_si.empty()) shared[f_si] = SharedFormula{formula, cur};
                } else if (f_kind == "shared" && !f_si.empty()) {
                    if (auto it = shared.find(f_si); it != shared.end()) {
                        formula = offset_formula(it->second.text,
                                                 static_cast<int64_t>(cur.row) - static_cast<int64_t>(it->second.origin.row),
                                                 static_cast<int64_t>(cur.col) - static_cast<int64_t>(it->second.origin.col));
                    }
                }
            }
            if (!formula.empty()) {
                std::string with_eq = "=" + formula_from_ooxml(formula);
                auto cf = FormulaCompiler::compile(with_eq);
                if (cf->compile_ok) {
                    col.set_formula(cur.row, std::move(with_eq), std::move(cf));
                    ++rep.formulas;
                    max_row = std::max(max_row, cur.row + 1);
                    ++rep.cells;
                    return;
                }
                ++rep.formulas_as_values;
                if (rep.formulas_as_values <= 5) {
                    rep.warnings.push_back(sheet_name + "!" + cur.to_a1() + ": kept cached value of unsupported formula =" + formula);
                }
            }

            CellValue val;
            const std::string v = xml_unescape(v_text);
            if (c_type == "s") {
                size_t idx = static_cast<size_t>(std::strtoull(v.c_str(), nullptr, 10));
                if (idx < sst.size()) val = CellValue::from_string(sst[idx]);
            } else if (c_type == "inlineStr") {
                val = CellValue::from_string(ooxml_unescape(is_text));
            } else if (c_type == "str") {
                val = CellValue::from_string(ooxml_unescape(v));
            } else if (c_type == "b") {
                val = CellValue::from_bool(v == "1" || v == "true");
            } else if (c_type == "e") {
                if (auto e = parse_error_literal(v)) val = CellValue::from_error(*e);
                else val = CellValue::from_string(v);
            } else if (c_type == "d") {
                if (auto d = IsoDate::parse(v.substr(0, std::min<size_t>(v.size(), 10)))) val = CellValue::from_date(*d);
                else val = CellValue::from_string(v);
            } else if (!v.empty()) {
                double d = 0.0;
                auto [p, ec] = std::from_chars(v.data(), v.data() + v.size(), d);
                if (ec != std::errc{}) {
                    val = CellValue::from_string(v);
                } else if (style >= 0 && static_cast<size_t>(style) < xf_is_date.size() && xf_is_date[static_cast<size_t>(style)]) {
                    auto dt = IsoDate::from_excel_serial(date1904 ? d + 1462.0 : d);
                    val = dt ? CellValue::from_date(*dt) : CellValue::from_double(d);
                } else {
                    Unit u{};
                    if (style >= 0 && static_cast<size_t>(style) < xf_unit.size() && xf_unit[static_cast<size_t>(style)]) {
                        u = *xf_unit[static_cast<size_t>(style)];
                    }
                    if (std::floor(d) == d && std::abs(d) < 9.0e15) val = CellValue::from_int(static_cast<int64_t>(d), u);
                    else val = CellValue::from_double(d, u);
                }
            }
            if (val.is_empty()) return;
            col.set_value(cur.row, val);
            max_row = std::max(max_row, cur.row + 1);
            ++rep.cells;
        };

        SaxHandler h;
        h.on_start = [&](std::string_view name, const XmlAttrs& a, bool self_closing) {
            if (name == "row") {
                if (const auto* r = attr(a, "r")) row_cursor = std::strtoull(r->c_str(), nullptr, 10);
                else ++row_cursor;
                col_cursor = 0;
            } else if (name == "c") {
                in_c = true;
                c_type.clear(); v_text.clear(); f_text.clear(); is_text.clear(); f_kind.clear(); f_si.clear();
                has_f = false;
                style = 0;
                if (const auto* r = attr(a, "r")) {
                    if (auto cc = CellCoord::from_a1(*r)) cur = *cc;
                } else {
                    cur = CellCoord{row_cursor == 0 ? 0 : row_cursor - 1, col_cursor};
                }
                col_cursor = cur.col + 1;
                if (const auto* t = attr(a, "t")) c_type = *t;
                if (const auto* s = attr(a, "s")) style = std::atoi(s->c_str());
                if (self_closing) in_c = false; // empty styled cell: nothing to store
            } else if (in_c && name == "v") {
                in_v = !self_closing;
            } else if (in_c && name == "f") {
                has_f = true;
                in_f = !self_closing;
                if (const auto* t = attr(a, "t")) f_kind = *t;
                if (const auto* si = attr(a, "si")) f_si = *si;
            } else if (in_c && name == "is") {
                in_is = true;
            } else if (in_is && name == "rPh") {
                ++rph_depth;
            } else if (in_is && name == "t" && rph_depth == 0) {
                in_is_t = !self_closing;
            } else if (name == "col") {
                const auto* mn = attr(a, "min");
                const auto* mx = attr(a, "max");
                const auto* w = attr(a, "width");
                if (mn && mx && w) {
                    uint32_t lo = static_cast<uint32_t>(std::max(1, std::atoi(mn->c_str())));
                    uint32_t hi = static_cast<uint32_t>(std::min(std::atoi(mx->c_str()), 1024));
                    for (uint32_t c = lo; c <= hi && c - lo < 1024; ++c) widths[c - 1] = column_px_from_width(std::atof(w->c_str()));
                }
            }
        };
        h.on_end = [&](std::string_view name) {
            if (name == "c" && in_c) {
                commit_cell();
                in_c = false;
            } else if (name == "v") in_v = false;
            else if (name == "f") in_f = false;
            else if (name == "is") in_is = false;
            else if (name == "rPh") --rph_depth;
            else if (name == "t") in_is_t = false;
        };
        h.on_text = [&](std::string_view text) {
            if (in_v) v_text.append(text);
            else if (in_f) f_text.append(text);
            else if (in_is_t) is_text += xml_unescape(text);
        };
        if (!sax_parse(*xml, h, err)) return fail(sheet_name + ": " + err);
        if (limit_hit) {
            rep.warnings.push_back("Cell limit reached (" + std::to_string(opts.max_cells) + "); remaining cells skipped");
        }

        sh->max_row = max_row;
        for (const auto& [c, w] : widths) {
            if (c < sh->columns.size()) sh->columns[c].schema.width_px = w;
        }
        if (sh->columns.size() < 26) {
            ensure_cols(25);
            for (const auto& [c, w] : widths) {
                if (c < sh->columns.size()) sh->columns[c].schema.width_px = w;
            }
        }
        if (sref.hidden) rep.warnings.push_back("Sheet '" + sheet_name + "' was hidden in Excel");
    }

    if (rep.formulas_as_values > 5) {
        rep.warnings.push_back(std::to_string(rep.formulas_as_values - 5) + " more unsupported formulas were imported as values");
    }
    wb.rebuild_dag_and_recalc_all();
    return rep;
}

XlsxImportReport import_xlsx_file(Workbook& wb, const std::string& utf8_path, const XlsxImportOptions& opts) {
    XlsxImportReport rep;
    std::filesystem::path p(std::u8string(reinterpret_cast<const char8_t*>(utf8_path.data()), utf8_path.size()));
    std::ifstream ifs(p, std::ios::binary | std::ios::ate);
    if (!ifs) {
        rep.ok = false;
        rep.error = "Cannot open file: " + utf8_path;
        return rep;
    }
    auto sz = ifs.tellg();
    if (sz <= 0 || static_cast<uint64_t>(sz) > 512ULL * 1024 * 1024) {
        rep.ok = false;
        rep.error = "Invalid .xlsx file size";
        return rep;
    }
    std::vector<uint8_t> bytes(static_cast<size_t>(sz));
    ifs.seekg(0);
    ifs.read(reinterpret_cast<char*>(bytes.data()), sz);
    return import_xlsx(wb, bytes, opts);
}

// ============================================================================
// Export
// ============================================================================
std::string formula_to_ooxml(std::string_view f) {
    static const std::set<std::string> kFuture = {
        "XLOOKUP", "IFS", "SWITCH", "CONCAT", "TEXTJOIN", "MAXIFS", "MINIFS", "IFNA", "XOR", "DAYS",
        "STDEV.S", "STDEV.P", "VAR.S", "VAR.P", "CEILING.MATH", "FLOOR.MATH"};
    std::string out;
    out.reserve(f.size() + 16);
    size_t i = 0;
    while (i < f.size()) {
        char c = f[i];
        if (c == '"') {
            size_t j = i + 1;
            while (j < f.size()) {
                if (f[j] == '"' && j + 1 < f.size() && f[j + 1] == '"') { j += 2; continue; }
                if (f[j] == '"') { ++j; break; }
                ++j;
            }
            out.append(f.substr(i, j - i));
            i = j;
            continue;
        }
        if (std::isalpha(static_cast<unsigned char>(c)) || c == '_') {
            size_t j = i;
            while (j < f.size() && (std::isalnum(static_cast<unsigned char>(f[j])) || f[j] == '_' || f[j] == '.')) ++j;
            std::string word(f.substr(i, j - i));
            std::string up = ascii_upper(word);
            if (j < f.size() && f[j] == '(') {
                if (up == "AVG") word = "AVERAGE";
                else if (kFuture.count(up)) word = "_xlfn." + up;
            }
            out += word;
            i = j;
            continue;
        }
        out.push_back(c);
        ++i;
    }
    return out;
}

namespace {

std::string number_text(double d) {
    return format_double_roundtrip(d);
}

} // namespace

XlsxExportReport export_xlsx(const Workbook& wb, std::vector<uint8_t>& out, const XlsxExportOptions& opts) {
    XlsxExportReport rep;
    const auto names = wb.sheet_names();
    if (names.empty()) {
        rep.ok = false;
        rep.error = "Workbook has no sheets";
        return rep;
    }

    // Unit symbols become custom number formats so Excel still shows "12.5 kg"
    std::map<std::string, int> unit_xf; // unit symbol -> cellXfs index
    std::vector<std::string> unit_codes;
    auto xf_for_unit = [&](const std::string& sym) -> int {
        if (sym.empty()) return 0;
        auto it = unit_xf.find(sym);
        if (it != unit_xf.end()) return it->second;
        int idx = 3 + static_cast<int>(unit_codes.size());
        std::string esc;
        for (char ch : sym) {
            if (ch == '"') esc += "\\\"";
            else esc.push_back(ch);
        }
        unit_codes.push_back("General\" " + esc + "\"");
        unit_xf[sym] = idx;
        return idx;
    };

    // Sheets whose columns carry custom names get a header row; references shift accordingly
    std::vector<std::string> header_sheets;
    for (const auto& n : names) {
        const Sheet* sh = wb.get_sheet(n);
        if (!opts.header_row_for_named_columns || !sh) continue;
        bool custom = false;
        for (uint32_t c = 0; c < sh->columns.size(); ++c) {
            if (sh->columns[c].schema.name != default_label(c)) { custom = true; break; }
        }
        if (custom) header_sheets.push_back(sh->name);
    }
    auto has_header = [&](const std::string& n) {
        return std::find(header_sheets.begin(), header_sheets.end(), n) != header_sheets.end();
    };

    ZipWriter zip;
    std::vector<std::string> sheet_xml(names.size());
    constexpr uint64_t kExcelMaxRows = 1'048'576;

    for (size_t si = 0; si < names.size(); ++si) {
        const Sheet* sh = wb.get_sheet(names[si]);
        const uint64_t shift = has_header(sh->name) ? 1 : 0;
        std::map<uint64_t, std::string> rows;
        auto add_cell = [&](uint64_t r, std::string xml) { rows[r] += xml; };

        if (shift) {
            for (uint32_t c = 0; c < sh->columns.size(); ++c) {
                std::string ref = CellCoord{0, c}.to_a1();
                add_cell(0, "<c r=\"" + ref + "\" t=\"inlineStr\" s=\"2\"><is><t xml:space=\"preserve\">" +
                                xml_escape(sh->columns[c].schema.name) + "</t></is></c>");
            }
        }

        bool truncated = false;
        bool redacted = false;
        // Emit cells in column-major order then rely on per-row concatenation sorted by column below
        std::map<uint64_t, std::map<uint32_t, std::string>> grid;
        for (uint32_t c = 0; c < sh->columns.size(); ++c) {
            const Column& col = sh->columns[c];
            const bool enc = col.schema.encrypted;
            const bool reveal = enc && opts.include_decrypted && wb.is_key_unlocked(col.schema.key_id);
            for (uint64_t r : col.occupied_rows()) {
                const uint64_t xr = r + shift;
                if (xr >= kExcelMaxRows) { truncated = true; continue; }
                const std::string ref = CellCoord{xr, c}.to_a1();
                std::string cell;
                if (enc && !reveal) {
                    redacted = true;
                    cell = "<c r=\"" + ref + "\" t=\"inlineStr\"><is><t>[ENCRYPTED]</t></is></c>";
                    grid[xr][c] = std::move(cell);
                    ++rep.cells;
                    continue;
                }
                CellValue v = wb.get_cell_value(sh->name, CellCoord{r, c}, false);
                std::string f_xml;
                if (!enc) {
                    if (auto f = col.get_formula(r)) {
                        std::string text = *f;
                        for (const auto& hs : header_sheets) text = formula_after_row_insert(text, sh->name, hs, 0, 1);
                        std::string body = text.size() > 1 && text[0] == '=' ? text.substr(1) : text;
                        if (ascii_upper(body).find("WASM(") == std::string::npos) {
                            f_xml = "<f>" + xml_escape(formula_to_ooxml(body)) + "</f>";
                        }
                    }
                }
                auto open = [&](const char* t, int s) {
                    std::string o = "<c r=\"" + ref + "\"";
                    if (t) o += std::string(" t=\"") + t + "\"";
                    if (s) o += " s=\"" + std::to_string(s) + "\"";
                    return o + ">";
                };
                if (v.is_numeric()) {
                    cell = open(nullptr, xf_for_unit(v.unit.to_string())) + f_xml + "<v>" + number_text(*v.as_double()) + "</v></c>";
                } else if (v.is_date()) {
                    cell = open(nullptr, 1) + f_xml + "<v>" + number_text(std::get<IsoDate>(v.data).to_excel_serial()) + "</v></c>";
                } else if (v.is_bool()) {
                    cell = open("b", 0) + f_xml + "<v>" + (std::get<bool>(v.data) ? "1" : "0") + "</v></c>";
                } else if (v.is_error()) {
                    std::string e(to_string(v.error()));
                    if (!parse_error_literal(e) || e == "#UNIT!" || e == "#CYCLE!" || e == "#TYPE!" || e == "#SEC!" || e == "#WASM!") e = "#VALUE!";
                    cell = open("e", 0) + f_xml + "<v>" + e + "</v></c>";
                } else if (v.is_string()) {
                    const std::string& s = std::get<std::string>(v.data);
                    if (!f_xml.empty()) {
                        cell = open("str", 0) + f_xml + "<v>" + xml_escape(s) + "</v></c>";
                    } else {
                        cell = open("inlineStr", 0) + "<is><t xml:space=\"preserve\">" + xml_escape(s) + "</t></is></c>";
                    }
                } else if (!f_xml.empty()) {
                    cell = open(nullptr, 0) + f_xml + "</c>";
                } else {
                    continue;
                }
                grid[xr][c] = std::move(cell);
                ++rep.cells;
            }
        }
        for (auto& [r, cols] : grid) {
            for (auto& [c, xml] : cols) rows[r] += xml;
        }
        if (truncated) rep.warnings.push_back("Sheet '" + sh->name + "' exceeds Excel's 1,048,576-row limit; extra rows were not exported");
        if (redacted) rep.warnings.push_back("Encrypted columns in '" + sh->name + "' were exported as [ENCRYPTED]");

        std::string x;
        x.reserve(1024 + rows.size() * 64);
        x += "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
        x += "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" "
             "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">";
        if (shift) {
            x += "<sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>";
        }
        x += "<sheetFormatPr defaultRowHeight=\"15\"/>";
        if (!sh->columns.empty()) {
            x += "<cols>";
            for (uint32_t c = 0; c < sh->columns.size(); ++c) {
                double w = std::max(1.0, (static_cast<double>(sh->columns[c].schema.width_px) - 5.0) / 7.0);
                char buf[96];
                std::snprintf(buf, sizeof(buf), "<col min=\"%u\" max=\"%u\" width=\"%.2f\" customWidth=\"1\"/>", c + 1, c + 1, w);
                x += buf;
            }
            x += "</cols>";
        }
        x += "<sheetData>";
        for (const auto& [r, cells] : rows) {
            x += "<row r=\"" + std::to_string(r + 1) + "\">" + cells + "</row>";
        }
        x += "</sheetData></worksheet>";
        sheet_xml[si] = std::move(x);
    }

    // Package parts
    std::string ct = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                     "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">"
                     "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>"
                     "<Default Extension=\"xml\" ContentType=\"application/xml\"/>"
                     "<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>"
                     "<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>"
                     "<Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>";
    for (size_t i = 0; i < names.size(); ++i) {
        ct += "<Override PartName=\"/xl/worksheets/sheet" + std::to_string(i + 1) +
              ".xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>";
    }
    ct += "</Types>";

    const std::string root_rels =
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">"
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>"
        "<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties\" Target=\"docProps/app.xml\"/>"
        "</Relationships>";

    const std::string app_xml =
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
        "<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\"><Application>AegisSheet</Application></Properties>";

    std::string wbx = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                      "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" "
                      "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets>";
    std::string wbrels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                         "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">";
    for (size_t i = 0; i < names.size(); ++i) {
        std::string excel_name = names[i].substr(0, 31);
        wbx += "<sheet name=\"" + xml_escape(excel_name, true) + "\" sheetId=\"" + std::to_string(i + 1) +
               "\" r:id=\"rId" + std::to_string(i + 1) + "\"/>";
        wbrels += "<Relationship Id=\"rId" + std::to_string(i + 1) +
                  "\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet" +
                  std::to_string(i + 1) + ".xml\"/>";
        if (names[i].size() > 31) rep.warnings.push_back("Sheet name '" + names[i] + "' truncated to 31 characters for Excel");
    }
    wbx += "</sheets><calcPr calcId=\"191029\" fullCalcOnLoad=\"1\"/></workbook>";
    wbrels += "<Relationship Id=\"rId" + std::to_string(names.size() + 1) +
              "\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>";

    std::string styles = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                         "<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">";
    styles += "<numFmts count=\"" + std::to_string(1 + unit_codes.size()) + "\"><numFmt numFmtId=\"164\" formatCode=\"yyyy\\-mm\\-dd\"/>";
    for (size_t i = 0; i < unit_codes.size(); ++i) {
        styles += "<numFmt numFmtId=\"" + std::to_string(165 + i) + "\" formatCode=\"" + xml_escape(unit_codes[i], true) + "\"/>";
    }
    styles += "</numFmts>";
    styles += "<fonts count=\"2\"><font><sz val=\"11\"/><name val=\"Malgun Gothic\"/><family val=\"2\"/></font>"
              "<font><b/><sz val=\"11\"/><name val=\"Malgun Gothic\"/><family val=\"2\"/></font></fonts>"
              "<fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills>"
              "<borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>"
              "<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>";
    styles += "<cellXfs count=\"" + std::to_string(3 + unit_codes.size()) + "\">"
              "<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>"
              "<xf numFmtId=\"164\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>"
              "<xf numFmtId=\"0\" fontId=\"1\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\"/>";
    for (size_t i = 0; i < unit_codes.size(); ++i) {
        styles += "<xf numFmtId=\"" + std::to_string(165 + i) + "\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>";
    }
    styles += "</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>";

    zip.add("[Content_Types].xml", ct);
    zip.add("_rels/.rels", root_rels);
    zip.add("docProps/app.xml", app_xml);
    zip.add("xl/workbook.xml", wbx);
    zip.add("xl/_rels/workbook.xml.rels", wbrels);
    zip.add("xl/styles.xml", styles);
    for (size_t i = 0; i < names.size(); ++i) {
        zip.add("xl/worksheets/sheet" + std::to_string(i + 1) + ".xml", sheet_xml[i]);
        if (zip.size() > 0xF0000000ULL) {
            rep.ok = false;
            rep.error = "Export exceeds 4 GB ZIP limit";
            return rep;
        }
    }
    out = zip.finish();
    return rep;
}

XlsxExportReport export_xlsx_file(const Workbook& wb, const std::string& utf8_path, const XlsxExportOptions& opts) {
    std::vector<uint8_t> bytes;
    XlsxExportReport rep = export_xlsx(wb, bytes, opts);
    if (!rep.ok) return rep;
    std::filesystem::path p(std::u8string(reinterpret_cast<const char8_t*>(utf8_path.data()), utf8_path.size()));
    std::filesystem::path tmp = p;
    tmp += ".tmp";
    {
        std::ofstream ofs(tmp, std::ios::binary | std::ios::trunc);
        if (!ofs) {
            rep.ok = false;
            rep.error = "Cannot write file: " + utf8_path;
            return rep;
        }
        ofs.write(reinterpret_cast<const char*>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
        if (!ofs) {
            rep.ok = false;
            rep.error = "Write failed: " + utf8_path;
            return rep;
        }
    }
    std::error_code ec;
    std::filesystem::rename(tmp, p, ec);
    if (ec) {
        std::filesystem::remove(p, ec);
        std::filesystem::rename(tmp, p, ec);
        if (ec) {
            rep.ok = false;
            rep.error = "Could not replace " + utf8_path + " (is it open in Excel?)";
            std::filesystem::remove(tmp, ec);
        }
    }
    return rep;
}

} // namespace aegis::io
