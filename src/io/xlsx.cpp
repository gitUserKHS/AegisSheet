#include "io/xlsx.hpp"

#include "core/formula.hpp"
#include "security/safe_io.hpp"

#include <cstdio>
#include <cstdlib>
#include <tuple>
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

// Hidden defined name marking row 1 of a sheet as AegisSheet's column-name header row
inline constexpr const char* kSchemaHeaderName = "_AegisSchemaHeader";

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
    [[nodiscard]] std::vector<std::string> names() const {
        std::vector<std::string> out;
        for (const auto& [_, e] : entries_) out.push_back(e.name);
        return out;
    }

    bool has_prefix(std::string_view prefix) const {
        auto it=entries_.lower_bound(std::string(prefix));
        return it != entries_.end() && it->first.starts_with(prefix);
    }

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

class BitSink {
public:
    std::vector<uint8_t> out;
    void bits(uint32_t v, int n) {
        acc_ |= static_cast<uint64_t>(v) << cnt_;
        cnt_ += n;
        while (cnt_ >= 8) {
            out.push_back(static_cast<uint8_t>(acc_));
            acc_ >>= 8;
            cnt_ -= 8;
        }
    }
    void huff(uint32_t code, int len) { // Huffman codes are packed most-significant bit first
        uint32_t r = 0;
        for (int i = 0; i < len; ++i) r = (r << 1) | ((code >> i) & 1U);
        bits(r, len);
    }
    void flush() {
        if (cnt_ > 0) out.push_back(static_cast<uint8_t>(acc_));
        acc_ = 0;
        cnt_ = 0;
    }

private:
    uint64_t acc_ = 0;
    int cnt_ = 0;
};

void put_literal(BitSink& bs, uint32_t sym) {
    if (sym < 144) bs.huff(0x30 + sym, 8);
    else if (sym < 256) bs.huff(0x190 + (sym - 144), 9);
    else if (sym < 280) bs.huff(sym - 256, 7);
    else bs.huff(0xC0 + (sym - 280), 8);
}

std::vector<uint8_t> deflate_impl(std::span<const uint8_t> in) {
    static constexpr uint16_t lbase[29] = {3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31,
                                           35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258};
    static constexpr uint8_t lext[29] = {0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0};
    static constexpr uint16_t dbase[30] = {1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193,
                                           257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577};
    static constexpr uint8_t dext[30] = {0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13};
    constexpr int kHashBits = 15;
    constexpr size_t kWindow = 32768;
    BitSink bs;
    bs.out.reserve(in.size() / 3 + 64);
    bs.bits(1, 1); // BFINAL
    bs.bits(1, 2); // BTYPE = fixed Huffman
    const size_t n = in.size();
    std::vector<int64_t> head(1U << kHashBits, -1);
    std::vector<int64_t> prev(kWindow, -1);
    auto hash = [&](size_t i) {
        return ((static_cast<uint32_t>(in[i]) << 10) ^ (static_cast<uint32_t>(in[i + 1]) << 5) ^ in[i + 2]) & ((1U << kHashBits) - 1);
    };
    auto insert = [&](size_t p) {
        if (p + 2 >= n) return;
        const uint32_t h = hash(p);
        prev[p & (kWindow - 1)] = head[h];
        head[h] = static_cast<int64_t>(p);
    };
    // Big parts (the sheet XML of a 4-million-cell workbook is ~200 MB) use zlib's fast strategy:
    // a short hash chain, an early stop on a long match, and no hash inserts inside long matches.
    // Small parts keep the thorough search. Both are plain DEFLATE that any reader inflates.
    const bool fast = n > (4u << 20);
    const int max_chain = fast ? 8 : 48;
    const size_t nice_len = fast ? 64 : 258;
    const size_t max_insert = fast ? 16 : 258;
    size_t i = 0;
    while (i < n) {
        size_t best_len = 0, best_dist = 0;
        if (i + 2 < n) {
            const size_t maxlen = std::min<size_t>(258, n - i);
            int64_t cand = head[hash(i)];
            for (int chain = 0; cand >= 0 && chain < max_chain && best_len < nice_len; ++chain) {
                const size_t c = static_cast<size_t>(cand);
                const size_t dist = i - c;
                if (dist == 0 || dist > kWindow) break;
                if (in[c + best_len] == in[i + best_len]) {
                    size_t l = 0;
                    while (l < maxlen && in[c + l] == in[i + l]) ++l;
                    if (l > best_len) {
                        best_len = l;
                        best_dist = dist;
                        if (l == maxlen) break;
                    }
                }
                const int64_t next = prev[c & (kWindow - 1)];
                if (next >= cand) break; // stale ring entry
                cand = next;
            }
        }
        if (best_len >= 3) {
            int li = 28;
            while (lbase[li] > best_len) --li;
            put_literal(bs, 257 + static_cast<uint32_t>(li));
            if (lext[li]) bs.bits(static_cast<uint32_t>(best_len - lbase[li]), lext[li]);
            int di = 29;
            while (dbase[di] > best_dist) --di;
            bs.huff(static_cast<uint32_t>(di), 5);
            if (dext[di]) bs.bits(static_cast<uint32_t>(best_dist - dbase[di]), dext[di]);
            if (best_len <= max_insert) {
                for (size_t k = 0; k < best_len; ++k) insert(i + k);
            } else { // a long repeat: index its start and end only
                insert(i);
                for (size_t k = best_len - 3; k < best_len; ++k) insert(i + k);
            }
            i += best_len;
        } else {
            put_literal(bs, in[i]);
            insert(i);
            ++i;
        }
    }
    put_literal(bs, 256);
    bs.flush();
    return std::move(bs.out);
}

class ZipWriter {
public:
    void add(const std::string& name, std::string_view content) {
        Entry e;
        e.name = name;
        e.offset = buf_.size();
        std::span<const uint8_t> bytes(reinterpret_cast<const uint8_t*>(content.data()), content.size());
        e.crc = crc32(bytes);
        e.size = static_cast<uint32_t>(content.size());
        std::vector<uint8_t> packed = deflate_impl(bytes);
        const bool deflated = packed.size() < content.size();
        e.method = deflated ? 8 : 0;
        e.comp_size = deflated ? static_cast<uint32_t>(packed.size()) : e.size;
        put32(0x04034B50U);
        put16(20); put16(0x0800); put16(e.method); // version, flags (UTF-8 names), method
        put16(0); put16(0x21);                       // time/date (1980-01-01)
        put32(e.crc); put32(e.comp_size); put32(e.size);
        put16(static_cast<uint16_t>(name.size())); put16(0);
        buf_.insert(buf_.end(), name.begin(), name.end());
        if (deflated) buf_.insert(buf_.end(), packed.begin(), packed.end());
        else buf_.insert(buf_.end(), content.begin(), content.end());
        entries_.push_back(std::move(e));
    }

    std::vector<uint8_t> finish() {
        const size_t cd_start = buf_.size();
        for (const auto& e : entries_) {
            put32(0x02014B50U);
            put16(20); put16(20); put16(0x0800); put16(e.method);
            put16(0); put16(0x21);
            put32(e.crc); put32(e.comp_size); put32(e.size);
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
        uint32_t comp_size = 0;
        uint16_t method = 0;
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
            // Only complete references to real characters: no "&#12ab;", NUL, surrogates or > U+10FFFF
            if (ec == std::errc{} && p == digits.data() + digits.size() && cp > 0 && cp <= 0x10FFFF &&
                !(cp >= 0xD800 && cp <= 0xDFFF))
                append_utf8(out, cp);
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

constexpr std::array<std::string_view, 14> border_patterns{
    "none",         "thin",    "medium",        "dashed",     "dotted",           "thick",       "double", "hair",
    "mediumDashed", "dashDot", "mediumDashDot", "dashDotDot", "mediumDashDotDot", "slantDashDot"};

// Removes Excel's file-format-only function prefixes (_xlfn.XLOOKUP -> XLOOKUP) outside strings
// Copy quoted Excel strings and sheet names as a unit, including doubled quote characters.
size_t quoted_end(std::string_view text, size_t pos) {
    const char quote = text[pos++];
    while (pos < text.size()) {
        if (text[pos++] != quote) continue;
        if (pos == text.size() || text[pos] != quote) break;
        ++pos;
    }
    return pos;
}
std::string formula_from_ooxml(std::string_view f) {
    std::string out;
    out.reserve(f.size());
    for (size_t i = 0; i < f.size(); ++i) {
        char c = f[i];
        if (c == '"' || c == '\'') {
            auto end = quoted_end(f, i);
            out.append(f.substr(i, end - i));
            i = end - 1;
            continue;
        }
        if ((c == 'A' || c == 'a') && ascii_upper(f.substr(i, 12)) == "ANCHORARRAY(") {
            auto start = i + 12, end = start;
            while (end < f.size() && f[end] != ')') {
                if (f[end] == '\'')
                    end = quoted_end(f, end);
                else
                    ++end;
            }
            if (end < f.size()) {
                auto ref = trim_sv(f.substr(start, end - start));
                auto parsed = FormulaCompiler::compile(ref);
                if (parsed->compile_ok && parsed->code.size() == 2 && parsed->code[0].op == Opcode::LoadCell) {
                    out.append(ref);
                    out.push_back('#');
                    i = end;
                    continue;
                }
            }
        }
        if (c == '_' && i + 6 <= f.size()) {
            std::string pre = ascii_lower(f.substr(i, 6));
            if (pre == "_xlfn." || pre == "_xlws." || pre == "_xlpm.") { // _xlpm. = LET / LAMBDA parameter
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
    return static_cast<uint32_t>(std::clamp(std::lround(w * 7.0 + 5.0), 40L, 1790L));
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
std::optional<std::vector<uint8_t>> zip_pack(const std::vector<std::pair<std::string, std::string>>& entries, std::string& err) {
    constexpr uint64_t kZip32 = 0xFFFFFFFFULL;
    uint64_t total = 0;
    for (const auto& [name, content] : entries) {
        if (content.size() >= kZip32) {
            err = "Part " + name + " is larger than 4 GiB";
            return std::nullopt;
        }
        total += content.size() + name.size() + 64;
    }
    if (entries.size() > 60000) {
        err = "Too many parts";
        return std::nullopt;
    }
    ZipWriter zip;
    for (const auto& [name, content] : entries) {
        zip.add(name, content);
        if (zip.size() >= kZip32) {
            err = "The file would be larger than 4 GiB (ZIP32)";
            return std::nullopt;
        }
    }
    (void)total;
    auto out = zip.finish();
    if (out.size() >= kZip32) {
        err = "The file would be larger than 4 GiB (ZIP32)";
        return std::nullopt;
    }
    return out;
}

std::optional<std::vector<std::pair<std::string, std::string>>> zip_unpack(std::span<const uint8_t> bytes, uint64_t max_total, std::string& err) {
    security::ZipSecurityOptions zopts;
    zopts.max_uncompressed_bytes = max_total;
    zopts.max_compression_ratio = 2000.0; // JSON of repetitive data compresses far beyond Office files
    zopts.max_entries = 60'000;
    auto zv = security::validate_zip_archive_safe(bytes, zopts);
    if (!zv.safe) {
        err = "Rejected by zero-trust ZIP check: " + zv.reason;
        return std::nullopt;
    }
    ZipReader zip;
    if (!zip.open(bytes, err)) return std::nullopt;
    std::vector<std::pair<std::string, std::string>> out;
    uint64_t budget = max_total;
    for (const auto& name : zip.names()) {
        auto part = zip.read(name, budget, err);
        if (!part) return std::nullopt;
        budget -= std::min<uint64_t>(budget, part->size());
        out.emplace_back(name, std::move(*part));
    }
    return out;
}

// ---- Excel tables (ListObjects) ---------------------------------------------------------------
// AegisSheet has no table object, so an imported table keeps its look the way Excel draws it:
// the built-in table style is applied as ordinary cell styles (header fill, banded rows, lines)
// and the table's filter buttons become the sheet's AutoFilter.

// Theme accent colours accent1..accent6 (Office 2016+ defaults when the theme part is missing)
static std::array<uint32_t, 6> theme_accents(const std::optional<std::string>& theme_xml) {
    std::array<uint32_t, 6> acc{0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000, 0x5B9BD5, 0x70AD47};
    if (!theme_xml) return acc;
    const std::string& t = *theme_xml;
    for (int i = 0; i < 6; ++i) {
        const std::string tag = "<a:accent" + std::to_string(i + 1) + ">";
        const size_t at = t.find(tag);
        if (at == std::string::npos) continue;
        const size_t end = t.find("</a:accent", at);
        // srgbClr val="RRGGBB" or sysClr ... lastClr="RRGGBB"
        for (const char* key : {"lastClr=\"", "val=\""}) {
            const size_t v = t.find(key, at);
            if (v == std::string::npos || v > end) continue;
            const size_t s = v + std::strlen(key);
            if (s + 6 <= t.size()) {
                const std::string hex = t.substr(s, 6);
                if (hex.find_first_not_of("0123456789abcdefABCDEF") == std::string::npos) {
                    acc[static_cast<size_t>(i)] = static_cast<uint32_t>(std::stoul(hex, nullptr, 16));
                    break;
                }
            }
        }
    }
    return acc;
}

// Mixes a colour with white: f = 0.8 gives the pale band colour Excel uses for striped rows
static uint32_t tint_rgb(uint32_t rgb, double f) {
    auto ch = [&](int shift) {
        const double c = static_cast<double>((rgb >> shift) & 0xFF);
        return static_cast<uint32_t>(std::lround(c + (255.0 - c) * f)) << shift;
    };
    return ch(16) | ch(8) | ch(0);
}

struct TableLook {
    std::optional<uint32_t> header_fill, header_font, header_line, stripe_fill, body_fill, row_line, outline;
    bool header_bold = true;
    bool body_white_text = false;
};

// Approximates Excel's built-in TableStyleLight1..21 / Medium1..28 / Dark1..11 families
static TableLook table_look(std::string_view name, const std::array<uint32_t, 6>& accents) {
    TableLook look;
    int n = 0;
    std::string_view family;
    for (std::string_view f : {"TableStyleLight", "TableStyleMedium", "TableStyleDark"}) {
        if (name.starts_with(f)) {
            family = f;
            n = std::atoi(std::string(name.substr(f.size())).c_str());
            break;
        }
    }
    if (n <= 0) return look; // custom or unknown style: a bold header row only
    const int idx = (n - 1) % 7; // 0 = black/grey, 1..6 = accent1..accent6
    const uint32_t c = idx == 0 ? 0x000000 : accents[static_cast<size_t>(idx - 1)];
    const int block = (n - 1) / 7;
    const uint32_t stripe = idx == 0 ? 0xD9D9D9 : tint_rgb(c, 0.8);
    if (family == "TableStyleLight") {
        if (block == 0) {        // Light 1-7: header underline, pale stripes
            look.header_line = c;
            look.outline = c;
            look.stripe_fill = stripe;
        } else if (block == 1) { // Light 8-14: solid header, thin outline
            look.header_fill = c;
            look.header_font = 0xFFFFFF;
            look.outline = c;
        } else {                 // Light 15-21: full grid, pale stripes
            look.header_line = c;
            look.row_line = c;
            look.outline = c;
            look.stripe_fill = stripe;
        }
    } else if (family == "TableStyleMedium") {
        if (block == 0) {        // Medium 1-7 (Medium2 is Excel's default table style)
            look.header_fill = c;
            look.header_font = 0xFFFFFF;
            look.stripe_fill = stripe;
            look.row_line = idx == 0 ? 0xBFBFBF : tint_rgb(c, 0.4);
            look.outline = look.row_line;
        } else if (block == 1) { // Medium 8-14: solid header, shaded body
            look.header_fill = c;
            look.header_font = 0xFFFFFF;
            look.body_fill = stripe;
            look.stripe_fill = idx == 0 ? 0xBFBFBF : tint_rgb(c, 0.6);
        } else if (block == 2) { // Medium 15-21: header underline, grey stripes
            look.header_line = c;
            look.stripe_fill = 0xD9D9D9;
            look.outline = c;
        } else {                 // Medium 22-28: shaded grid
            look.header_fill = idx == 0 ? 0xBFBFBF : tint_rgb(c, 0.6);
            look.body_fill = stripe;
            look.stripe_fill = idx == 0 ? 0xBFBFBF : tint_rgb(c, 0.6);
            look.row_line = c;
            look.outline = c;
        }
    } else { // Dark: black header, dark body with white text
        look.header_fill = 0x000000;
        look.header_font = 0xFFFFFF;
        look.body_fill = idx == 0 ? 0x404040 : c;
        look.stripe_fill = idx == 0 ? 0x262626 : tint_rgb(c, 0.25);
        look.body_white_text = true;
    }
    return look;
}

// Applies one imported table's style to its cells. Explicit cell fills, font colours and borders
// win over the table style, as they do in Excel.
static void apply_table_look(Sheet& sh, CellCoord a, CellCoord b, bool has_header, bool stripes, const TableLook& look) {
    if (b.row < a.row || b.col < a.col) return;
    if ((b.row - a.row + 1) * static_cast<uint64_t>(b.col - a.col + 1) > 500'000) return;
    auto pen = [](CellStyle& st, int edge, uint32_t rgb) {
        if (st.borders & (1 << edge)) return;
        st.borders = static_cast<uint8_t>(st.borders | (1 << edge));
        st.pens[static_cast<size_t>(edge)] = BorderPen{1, rgb};
    };
    for (uint64_t r = a.row; r <= b.row; ++r) {
        const bool header = has_header && r == a.row;
        const uint64_t data_i = r - a.row - (has_header ? 1 : 0); // 0-based data row
        for (uint32_t col = a.col; col <= b.col; ++col) {
            CellStyle st = sh.styles.get(CellCoord{r, col}) ? *sh.styles.get(CellCoord{r, col}) : CellStyle{};
            const bool had_fill = st.fill_color.has_value();
            if (header) {
                if (look.header_bold) st.bold = true;
                if (!had_fill && look.header_fill) {
                    st.fill_color = look.header_fill;
                    if (!st.font_color && look.header_font) st.font_color = look.header_font;
                }
                if (look.header_line) pen(st, 3, *look.header_line);
            } else {
                std::optional<uint32_t> fill = look.body_fill;
                if (stripes && data_i % 2 == 0 && look.stripe_fill) fill = look.stripe_fill;
                if (!had_fill && fill) {
                    st.fill_color = fill;
                    if (!st.font_color && look.body_white_text) st.font_color = 0xFFFFFF;
                }
                if (look.row_line) {
                    pen(st, 2, *look.row_line);
                    pen(st, 3, *look.row_line);
                }
            }
            if (look.outline) {
                if (r == a.row) pen(st, 2, *look.outline);
                if (r == b.row) pen(st, 3, *look.outline);
                if (col == a.col) pen(st, 0, *look.outline);
                if (col == b.col) pen(st, 1, *look.outline);
            }
            // A plain body cell of a style without fills or lines stays unstyled (no empty entries)
            if (st.is_default()) sh.styles.erase(CellCoord{r, col});
            else sh.styles.set(CellCoord{r, col}, st);
        }
    }
}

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
    std::optional<std::array<uint32_t, 6>> theme_acc; // read on the first table that needs it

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
    const bool import_workbook = wb.sheet_names().empty();
    std::string workbook_code_name;
    bool date1904 = false;
    std::set<size_t> schema_header_sheets; // sheets whose row 1 holds AegisSheet column names
    std::vector<DefinedName> workbook_names;  // user names (workbook scope)
    {
        SaxHandler h;
        bool in_name = false;
        DefinedName cur_name;
        h.on_text = [&](std::string_view text) {
            if (in_name) cur_name.formula += xml_unescape(text);
        };
        h.on_end = [&](std::string_view name) {
            if (name != "definedName" || !in_name) return;
            in_name = false;
            if (!cur_name.formula.empty() && cur_name.formula.size() < 64 * 1024) {
                cur_name.formula = "=" + formula_from_ooxml(cur_name.formula);
                workbook_names.push_back(std::move(cur_name));
            }
            cur_name = DefinedName{};
        };
        h.on_start = [&](std::string_view name, const XmlAttrs& a, bool self_closing) {
            if (name == "definedName") {
                const auto* n = attr(a, "name");
                const auto* local = attr(a, "localSheetId");
                if (n && local && *n == kSchemaHeaderName) {
                    size_t idx = 0;
                    auto [p, ec] = std::from_chars(local->data(), local->data() + local->size(), idx);
                    if (ec == std::errc{} && p == local->data() + local->size()) schema_header_sheets.insert(idx);
                } else if (n && !local && !self_closing && n->rfind("_xlnm.", 0) != 0 && n->rfind("_Aegis", 0) != 0) {
                    in_name = true;
                    cur_name = DefinedName{*n, {}, {}};
                    if (const auto* c = attr(a, "comment")) cur_name.comment = *c;
                }
            } else if (name == "sheet") {
                SheetRef s;
                if (const auto* v = attr(a, "name")) s.name = *v;
                if (const auto* v = attr(a, "id")) s.rid = *v;
                if (const auto* v = attr(a, "state")) s.hidden = (*v != "visible");
                sheet_refs.push_back(std::move(s));
            } else if (name == "workbookPr") {
                if (const auto* v = attr(a, "codeName")) workbook_code_name = *v;
                if (const auto* v = attr(a, "date1904")) date1904 = (*v == "1" || *v == "true");
            }
        };
        if (!sax_parse(*wb_xml, h, err)) return fail("workbook.xml: " + err);
    }
    if (sheet_refs.empty()) return fail("Workbook contains no worksheets");
    // Names first, so cell formulas that use them compile while the sheets are read
    if (!workbook_names.empty()) wb.load_defined_names(std::move(workbook_names), import_workbook);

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

    std::vector<uint8_t> vba;
    for (const auto& [id, type] : rel_types) {
        if (!type.ends_with("/vbaProject")) continue;
        if (!import_workbook) {
            rep.warnings.push_back("Sheet import excludes the source workbook's VBA project");
            break;
        }
        auto project = zip.read(rel_targets[id], budget, err);
        if (!project) return fail(err);
        budget -= project->size();
        vba.assign(project->begin(), project->end());
        if (zip.has_prefix("xl/vbaprojectsignature") || zip.has_prefix("xl/activex/") || zip.has_prefix("xl/ctrlprops/") || zip.has_prefix("customui/")) {
            rep.warnings.push_back("VBA code is preserved. Signatures, controls and custom ribbons are not exported; save edits to a separate file.");
        }
        break;
    }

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
    std::vector<std::string> xf_date_code;
    std::vector<std::optional<Unit>> xf_unit;
    std::vector<CellStyle> xf_style; // presentation part of each cellXfs entry
    std::vector<CellStyle> dxf_style; // differential formats used by conditional formatting
    if (!styles_path.empty()) {
        if (auto xml = read_part(styles_path)) {
            std::map<int, std::string> custom;
            struct FontInfo { std::string family; int tenths = 0; bool b = false, i = false, u = false; std::optional<uint32_t> color; };
            std::vector<FontInfo> fonts;
            std::vector<std::optional<uint32_t>> fills;
            bool in_cell_xfs = false, in_fonts = false, in_fills = false, in_dxfs = false, in_font = false, in_fill = false;
            std::vector<BorderFormat> borders;
            int border_side = -1;
            bool in_borders = false;
            bool in_xf = false;
            FontInfo cur_font;
            std::optional<uint32_t> cur_fill;
            CellStyle cur_dxf;
            auto rgb_of = [](const XmlAttrs& a) -> std::optional<uint32_t> {
                const std::string* v = attr(a, "rgb");
                if (!v || v->size() < 6) return std::nullopt;
                uint32_t x = static_cast<uint32_t>(std::strtoul(v->c_str(), nullptr, 16)) & 0xFFFFFF;
                return x;
            };
            static const std::map<int, std::string> kBuiltinNumFmt = {
                {3, "#,##0"}, {4, "#,##0.00"}, {9, "0%"}, {10, "0.00%"}, {11, "0.00E+00"},
                // built-in time formats: the value stays a number (a fraction of a day)
                {18, "h:mm AM/PM"}, {19, "h:mm:ss AM/PM"}, {20, "h:mm"}, {21, "h:mm:ss"},
                {45, "mm:ss"}, {46, "h:mm:ss"}, {47, "mm:ss"}};
            SaxHandler h;
            h.on_start = [&](std::string_view name, const XmlAttrs& a, bool self_closing) {
                if (name == "borders")
                    in_borders = true;
                else if (in_borders && name == "border") {
                    borders.emplace_back();
                    border_side = -1;
                } else if (in_borders && !borders.empty() && attr(a, "style")) {
                    border_side = name == "left" || name == "start"  ? 0
                                  : name == "right" || name == "end" ? 1
                                  : name == "top"                    ? 2
                                  : name == "bottom"                 ? 3
                                                                     : -1;
                    auto it = std::find(border_patterns.begin(), border_patterns.end(), *attr(a, "style"));
                    if (border_side >= 0 && it != border_patterns.end() && it != border_patterns.begin()) {
                        borders.back().borders |= uint8_t(1 << border_side);
                        borders.back().pens[border_side].pattern = uint8_t(it - border_patterns.begin());
                    }
                } else if (in_borders && name == "color" && border_side >= 0) {
                    borders.back().pens[border_side].rgb = rgb_of(a);
                } else if (name == "numFmt") {
                    const std::string* id = attr(a, "numFmtId");
                    const std::string* code = attr(a, "formatCode");
                    if (id && code) custom[std::atoi(id->c_str())] = *code;
                } else if (name == "fonts") {
                    in_fonts = true;
                } else if (name == "fills") {
                    in_fills = true;
                } else if (name == "dxfs") {
                    in_dxfs = true;
                } else if (name == "dxf" && in_dxfs) {
                    cur_dxf = CellStyle{};
                } else if (name == "font" && (in_fonts || in_dxfs)) {
                    in_font = true;
                    cur_font = FontInfo{};
                    if (self_closing) {
                        in_font = false;
                        if (in_fonts) fonts.push_back(cur_font);
                    }
                } else if (in_font && (name == "b" || name == "i" || name == "u")) {
                    const std::string* v = attr(a, "val");
                    bool on = !v || (*v != "0" && *v != "false" && *v != "none");
                    if (name == "b")
                        cur_font.b = on;
                    else if (name == "i")
                        cur_font.i = on;
                    else
                        cur_font.u = on;
                } else if (in_font && name == "name") {
                    if (auto v = attr(a, "val")) cur_font.family = *v;
                } else if (in_font && name == "sz") {
                    if (auto v = attr(a, "val")) {
                        double pt = std::atof(v->c_str());
                        if (pt >= 1 && pt <= 409) cur_font.tenths = int(std::round(pt * 10));
                    }
                } else if (in_font && name == "color") {
                    cur_font.color = rgb_of(a);
                } else if (name == "fill" && (in_fills || in_dxfs)) {
                    in_fill = true;
                    cur_fill.reset();
                } else if (in_fill && (name == "fgColor" || name == "bgColor")) {
                    if (auto c = rgb_of(a); c && (!cur_fill || name == "fgColor")) cur_fill = c;
                } else if (name == "cellXfs") {
                    in_cell_xfs = true;
                } else if (name == "xf" && in_cell_xfs) {
                    int id = 0;
                    if (const std::string* v = attr(a, "numFmtId")) id = std::atoi(v->c_str());
                    bool is_date = is_builtin_date_numfmt(id);
                    // Format to show a date that carries a time of day (kept as its serial number)
                    std::string date_code = id == 22 ? "yyyy-mm-dd h:mm" : "yyyy-mm-dd";
                    std::optional<Unit> unit;
                    CellStyle st;
                    if (const auto* border = attr(a, "borderId")) {
                        auto n = std::strtoul(border->c_str(), nullptr, 10);
                        if (n < borders.size()) static_cast<BorderFormat&>(st) = borders[n];
                    }
                    if (auto it = custom.find(id); it != custom.end()) {
                        is_date = is_date_format_code(it->second);
                        if (is_date) {
                            date_code.clear();
                            int depth = 0;
                            for (char ch : it->second) { // [$-412] locale tags and [h] brackets
                                if (ch == '[') ++depth;
                                else if (ch == ']') { if (depth) --depth; }
                                else if (!depth) date_code.push_back(ch);
                            }
                        }
                        if (!is_date) unit = unit_from_format_code(it->second);
                        if (!is_date && !unit) {
                            std::string code;
                            int depth = 0;
                            for (char ch : it->second) { // drop [$-412] / [Red] tags we do not render
                                if (ch == '[') {
                                    ++depth;
                                    continue;
                                }
                                if (ch == ']') {
                                    if (depth) --depth;
                                    continue;
                                }
                                if (!depth) code.push_back(ch);
                            }
                            if (ascii_upper(code) != "GENERAL" && code != "@") st.num_format = code;
                        }
                    } else if (auto bt = kBuiltinNumFmt.find(id); bt != kBuiltinNumFmt.end()) {
                        st.num_format = bt->second;
                    }
                    int font_id = 0, fill_id = 0;
                    if (const std::string* v = attr(a, "fontId")) font_id = std::atoi(v->c_str());
                    if (const std::string* v = attr(a, "fillId")) fill_id = std::atoi(v->c_str());
                    if (font_id >= 0 && static_cast<size_t>(font_id) < fonts.size()) {
                        const auto& f = fonts[static_cast<size_t>(font_id)];
                        st.bold = f.b;
                        st.italic = f.i;
                        st.underline = f.u;
                        st.font_name = f.family;
                        st.font_tenths = f.tenths;
                        if (f.color && *f.color != 0) st.font_color = f.color; // black = automatic
                    }
                    if (fill_id >= 2 && static_cast<size_t>(fill_id) < fills.size()) st.fill_color = fills[static_cast<size_t>(fill_id)];
                    xf_is_date.push_back(is_date);
                    xf_date_code.push_back(std::move(date_code));
                    xf_unit.push_back(std::move(unit));
                    xf_style.push_back(std::move(st));
                    in_xf = !self_closing;
                } else if (in_xf && name == "alignment") {
                    if (const std::string* hz = attr(a, "horizontal")) {
                        if (*hz == "left")
                            xf_style.back().align = HAlign::Left;
                        else if (*hz == "center" || *hz == "centerContinuous")
                            xf_style.back().align = HAlign::Center;
                        else if (*hz == "right")
                            xf_style.back().align = HAlign::Right;
                    }
                    if (const std::string* wt = attr(a, "wrapText"); wt && (*wt == "1" || *wt == "true"))
                        xf_style.back().wrap = true;
                }
            };
            h.on_end = [&](std::string_view name) {
                if (in_borders && name != "color") border_side = -1;
                if (name == "borders") in_borders = false;
                if (name == "cellXfs")
                    in_cell_xfs = false;
                else if (name == "xf")
                    in_xf = false;
                else if (name == "fonts")
                    in_fonts = false;
                else if (name == "fills")
                    in_fills = false;
                else if (name == "dxfs")
                    in_dxfs = false;
                else if (name == "font" && in_font) {
                    in_font = false;
                    if (in_dxfs) {
                        cur_dxf.bold = cur_font.b;
                        cur_dxf.italic = cur_font.i;
                        cur_dxf.underline = cur_font.u;
                        if (cur_font.color) cur_dxf.font_color = cur_font.color;
                    } else {
                        fonts.push_back(cur_font);
                    }
                } else if (name == "fill" && in_fill) {
                    in_fill = false;
                    if (in_dxfs)
                        cur_dxf.fill_color = cur_fill;
                    else
                        fills.push_back(cur_fill);
                } else if (name == "dxf" && in_dxfs) {
                    dxf_style.push_back(cur_dxf);
                }
            };
            sax_parse(*xml, h, err);
        }
    }

    std::map<std::string,std::string> imported_names;
    std::vector<std::string> header_sheets_imported;
    // 4. Worksheets
    uint64_t total_cells = 0;
    for (size_t sheet_index = 0; sheet_index < sheet_refs.size(); ++sheet_index) {
        const auto& sref = sheet_refs[sheet_index];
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
        imported_names[sref.name] = sheet_name;
        if (!wb.create_sheet(sheet_name, {})) return fail("Could not create sheet '" + sheet_name + "'");
        Sheet* sh = wb.get_sheet(sheet_name);
        rep.sheets.push_back(sheet_name);
        if (schema_header_sheets.contains(sheet_index)) header_sheets_imported.push_back(sheet_name);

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
        std::set<uint64_t> hidden_rows_seen;
        std::vector<std::pair<std::string, std::string>> hyperlink_refs; // (cell, relationship id)

        // Per-cell state
        CellCoord cur{};
        uint64_t row_cursor = 0;
        uint32_t col_cursor = 0;
        std::string c_type, v_text, f_text, is_text;
        std::string f_kind, f_si, f_ref;
        std::vector<std::pair<CellCoord, CellCoord>> array_blocks; // spill blocks of array formulas
        std::string drawing_rid;
        // conditional formatting / autofilter parsing state
        std::vector<std::pair<CellCoord, CellCoord>> cf_ranges;
        std::string cf_type, cf_op, cf_text, cf_formula;
        std::vector<uint32_t> cf_colors;
        std::vector<std::string> cf_thresholds;
        double midpoint_percentile = 0;
        int cf_dxf = -1;
        bool in_cf_rule = false, in_cf_formula = false, in_filter_col = false;
        // data validation parsing state
        bool in_dv = false;
        int dv_field = 0; // 1 = inside <formula1>, 2 = inside <formula2>
        std::string dv_type, dv_op, dv_sqref, dv_f1, dv_f2;
        bool filter_and = false;
        uint32_t filter_col = 0;
        bool literal_filter = false;
        std::vector<std::string> filter_vals;
        std::vector<std::string> custom_filters;
        auto apply_style_of = [&](int st_idx) {
            if (st_idx > 0 && static_cast<size_t>(st_idx) < xf_style.size() && !xf_style[static_cast<size_t>(st_idx)].is_default()) {
                sh->styles.set(cur, xf_style[static_cast<size_t>(st_idx)]);
            }
        };
        auto parse_range = [](std::string_view ref) -> std::optional<std::pair<CellCoord, CellCoord>> {
            size_t bang = ref.rfind('!');
            if (bang != std::string_view::npos) ref = ref.substr(bang + 1);
            std::string clean;
            for (char ch : ref) if (ch != '$') clean.push_back(ch);
            size_t colon = clean.find(':');
            auto a = CellCoord::from_a1(clean.substr(0, colon));
            if (!a) return std::nullopt;
            auto b = colon == std::string::npos ? a : CellCoord::from_a1(clean.substr(colon + 1));
            if (!b) return std::nullopt;
            return std::make_pair(CellCoord{std::min(a->row, b->row), std::min(a->col, b->col)},
                                  CellCoord{std::max(a->row, b->row), std::max(a->col, b->col)});
        };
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
            apply_style_of(style);

            // Cached results inside an array formula's block are recomputed by the spill
            if (!has_f) {
                for (const auto& [ba, bb] : array_blocks) {
                    if (cur.row >= ba.row && cur.row <= bb.row && cur.col >= ba.col && cur.col <= bb.col && !(cur == ba)) return;
                }
            }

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
                auto cf = wb.compile_formula(with_eq, sheet_name);
                if (cf->compile_ok) {
                    if (f_kind == "array") if (auto blk = parse_range(f_ref)) array_blocks.push_back(*blk);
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
                    const double serial = date1904 ? d + 1462.0 : d;
                    // A fractional serial is a date-time (its time of day is kept to the second);
                    // its format code comes along so it displays the way Excel showed it
                    auto dt = IsoDate::from_excel_serial(serial);
                    val = dt ? CellValue::from_date(*dt) : CellValue::from_double(d);
                    const auto si = static_cast<size_t>(style);
                    if (dt && dt->has_time() && si < xf_date_code.size() && !xf_date_code[si].empty())
                        sh->styles.edit(cur, [&](CellStyle& cs) { cs.num_format = xf_date_code[si]; });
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
            if (name == "sheetPr") {
                if (const auto* code = attr(a, "codeName"); code && import_workbook) sh->code_name = *code;
            } else if (name == "pane") {
                const auto* state = attr(a,"state");
                if (state && (*state == "frozen" || *state == "frozenSplit")) {
                    if (auto* v = attr(a,"xSplit")) sh->frozen_cols = uint32_t(std::clamp(std::atoi(v->c_str()),0,1024));
                    if (auto* v = attr(a,"ySplit")) sh->frozen_rows = std::clamp(std::atoi(v->c_str()),0,2000000);
                }
            } else if (name == "row") {
                if (const auto* r = attr(a, "r"))
                    row_cursor = std::strtoull(r->c_str(), nullptr, 10);
                else
                    ++row_cursor;
                col_cursor = 0;
                if (const auto* hd = attr(a, "hidden"); hd && (*hd == "1" || *hd == "true") && row_cursor >= 1 && row_cursor <= 1048576)
                    hidden_rows_seen.insert(row_cursor - 1);
                if (const auto* ht = attr(a, "ht"); ht && row_cursor >= 1 && row_cursor <= 1048576) {
                    const double pt = std::atof(ht->c_str());
                    const auto* custom = attr(a, "customHeight");
                    const bool is_custom = custom && (*custom == "1" || *custom == "true");
                    if (pt > 0 && (is_custom || pt > 20.5))
                        sh->row_heights[row_cursor - 1] = static_cast<uint32_t>(std::clamp(std::lround(pt / 0.75), 8L, 600L));
                }
            } else if (name == "dataValidation") {
                in_dv = true;
                dv_type = attr(a, "type") ? *attr(a, "type") : "";
                dv_op = attr(a, "operator") ? *attr(a, "operator") : "between";
                dv_sqref = attr(a, "sqref") ? *attr(a, "sqref") : "";
                dv_f1.clear();
                dv_f2.clear();
            } else if (in_dv && (name == "formula1" || name == "formula2")) {
                dv_field = self_closing ? 0 : name == "formula1" ? 1 : 2;
            } else if (name == "c") {
                in_c = true;
                c_type.clear();
                v_text.clear();
                f_text.clear();
                is_text.clear();
                f_kind.clear();
                f_si.clear();
                f_ref.clear();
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
                if (self_closing) {
                    in_c = false; // empty cell that only carries formatting
                    ensure_cols(cur.col);
                    apply_style_of(style);
                }
            } else if (in_c && name == "v") {
                in_v = !self_closing;
            } else if (in_c && name == "f") {
                has_f = true;
                in_f = !self_closing;
                if (const auto* t = attr(a, "t")) f_kind = *t;
                if (const auto* si = attr(a, "si")) f_si = *si;
                if (const auto* rf = attr(a, "ref")) f_ref = *rf;
            } else if (in_c && name == "is") {
                in_is = true;
            } else if (in_is && name == "rPh") {
                ++rph_depth;
            } else if (in_is && name == "t" && rph_depth == 0) {
                in_is_t = !self_closing;
            } else if (name == "drawing") {
                if (const auto* id = attr(a, "id")) drawing_rid = *id;
            } else if (name == "hyperlink") {
                const auto* ref = attr(a, "ref");
                const auto* id = attr(a, "id");
                if (ref && id) hyperlink_refs.emplace_back(*ref, *id);
            } else if (name == "mergeCell") {
                if (const auto* ref = attr(a, "ref"))
                    if (auto m = parse_range(*ref); m && m->second.col < 1024 && m->second.row < 1048576 && m->first != m->second) {
                        sh->merges.push_back({m->first, m->second});
                        ensure_cols(m->second.col);
                    }
            } else if (name == "autoFilter") {
                if (const auto* rf = attr(a, "ref")) {
                    if (auto blk = parse_range(*rf)) sh->filter = AutoFilter{true, blk->first.row, blk->first.col, blk->second.col, {}};
                }
            } else if (name == "filterColumn" && sh->filter.active) {
                in_filter_col = true;
                filter_col = sh->filter.c0 + static_cast<uint32_t>(std::atoi(attr(a, "colId") ? attr(a, "colId")->c_str() : "0"));
                literal_filter = false;
                filter_vals.clear();
                custom_filters.clear();
            } else if (in_filter_col && name == "filters") {
                literal_filter = true;
                if (auto blank = attr(a,"blank"); blank && (*blank == "1" || *blank == "true")) filter_vals.emplace_back();
            } else if (in_filter_col && name == "customFilters") {
                const auto* flag = attr(a, "and");
                filter_and = flag && (*flag == "1" || *flag == "true");
            } else if (in_filter_col && name == "filter") {
                if (const auto* v = attr(a, "val")) filter_vals.push_back(*v);
            } else if (in_filter_col && name == "customFilter") {
                static const std::map<std::string, std::string> kOps = {
                    {"equal", ""}, {"notEqual", "<>"}, {"greaterThan", ">"}, {"greaterThanOrEqual", ">="},
                    {"lessThan", "<"}, {"lessThanOrEqual", "<="}};
                std::string op = attr(a, "operator") ? *attr(a, "operator") : "equal";
                std::string val = attr(a, "val") ? *attr(a, "val") : "";
                if (auto it = kOps.find(op); it != kOps.end()) custom_filters.push_back(it->second + val);
            } else if (name == "conditionalFormatting") {
                cf_ranges.clear();
                if (const auto* sq = attr(a, "sqref")) {
                    std::string_view rest = *sq;
                    while (!rest.empty()) {
                        size_t sp = rest.find(' ');
                        if (auto blk = parse_range(rest.substr(0, sp))) cf_ranges.push_back(*blk);
                        if (sp == std::string_view::npos) break;
                        rest.remove_prefix(sp + 1);
                    }
                }
            } else if (name == "cfRule") {
                in_cf_rule = true;
                cf_type = attr(a, "type") ? *attr(a, "type") : "";
                cf_op = attr(a, "operator") ? *attr(a, "operator") : "";
                cf_text = attr(a, "text") ? *attr(a, "text") : "";
                cf_dxf = attr(a, "dxfId") ? std::atoi(attr(a, "dxfId")->c_str()) : -1;
                cf_formula.clear();
                cf_colors.clear();
                cf_thresholds.clear();
                midpoint_percentile = 0;
            } else if (in_cf_rule && name == "color") {
                if (const auto* v = attr(a, "rgb")) cf_colors.push_back(std::strtoul(v->c_str(), nullptr, 16) & 0xFFFFFF);
            } else if (in_cf_rule && name == "cfvo") {
                cf_thresholds.push_back(attr(a, "type") ? *attr(a, "type") : "");
                if (cf_thresholds.size() == 2 && attr(a, "val")) midpoint_percentile = std::atof(attr(a, "val")->c_str());
            } else if (in_cf_rule && name == "formula") {
                in_cf_formula = !self_closing;
            } else if (name == "col") {
                const auto* mn = attr(a, "min");
                const auto* mx = attr(a, "max");
                const auto* w = attr(a, "width");
                if (mn && mx && w) {
                    uint32_t lo = static_cast<uint32_t>(std::max(1, std::atoi(mn->c_str())));
                    uint32_t hi = static_cast<uint32_t>(std::min(std::atoi(mx->c_str()), 1024));
                    for (uint32_t c = lo; c <= hi && c - lo < 1024; ++c)
                        widths[c - 1] = column_px_from_width(std::atof(w->c_str()));
                }
                if (const auto* hd = attr(a, "hidden"); mn && mx && hd && (*hd == "1" || *hd == "true")) {
                    uint32_t lo = static_cast<uint32_t>(std::max(1, std::atoi(mn->c_str())));
                    uint32_t hi = static_cast<uint32_t>(std::min(std::atoi(mx->c_str()), 1024));
                    for (uint32_t c = lo; c <= hi && c - lo < 1024; ++c) sh->hidden_cols.insert(c - 1);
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
            else if (name == "formula") in_cf_formula = false;
            else if (name == "formula1" || name == "formula2") dv_field = 0;
            else if (name == "dataValidation" && in_dv) {
                in_dv = false;
                std::string f1 = xml_unescape(dv_f1), f2 = xml_unescape(dv_f2);
                std::optional<std::string> spec;
                if (dv_type == "list" && f1.size() >= 2 && f1.front() == '"' && f1.back() == '"') {
                    spec = f1.substr(1, f1.size() - 2);
                } else if ((dv_type == "whole" || dv_type == "decimal") && dv_op == "between" && !f1.empty() && !f2.empty()) {
                    spec = (dv_type == "whole" ? "정수 " : "") + f1 + "~" + f2;
                }
                bool used = false;
                if (spec) {
                    std::string_view rest = dv_sqref;
                    while (!rest.empty()) {
                        size_t sp = rest.find(' ');
                        if (auto blk = parse_range(rest.substr(0, sp)); blk && blk->second.col < 1024)
                            if (auto v = parse_validation_spec(*spec, {blk->first, blk->second})) {
                                sh->validations.push_back(std::move(*v));
                                used = true;
                            }
                        if (sp == std::string_view::npos) break;
                        rest.remove_prefix(sp + 1);
                    }
                }
                if (!used)
                    rep.warnings.push_back(sheet_name + ": data validation '" + dv_type + "' (" + dv_sqref +
                                           ") is not supported and was skipped");
            } else if (name == "filterColumn" && in_filter_col) {
                in_filter_col = false;
                std::string crit;
                if (!filter_vals.empty()) {
                    for (size_t k = 0; k < filter_vals.size(); ++k) crit += (k ? "|" : "") + filter_vals[k];
                } else if (custom_filters.size() == 1) {
                    crit = custom_filters[0];
                } else if (!custom_filters.empty()) {
                    crit = custom_filters[0];
                    sh->filter.second[filter_col] = {custom_filters[1], filter_and};
                }
                if (literal_filter) sh->filter.values[filter_col] = {filter_vals.begin(),filter_vals.end()};
                if (!custom_filters.empty() || literal_filter) sh->filter.criteria[filter_col] = crit;
            } else if (name == "cfRule" && in_cf_rule) {
                in_cf_rule = false;
                std::string crit;
                bool ok = true;
                std::string f = xml_unescape(cf_formula);
                std::string operand = f;
                if (operand.size() >= 2 && operand.front() == '"' && operand.back() == '"') operand = operand.substr(1, operand.size() - 2);
                CondKind kind = CondKind::Highlight;
                if (cf_type == "dataBar" || cf_type == "colorScale") {
                    kind = cf_type == "dataBar" ? CondKind::DataBar : CondKind::ColorScale;
                    const bool three = kind == CondKind::ColorScale && cf_colors.size() == 3 && midpoint_percentile == 50 &&
                                       cf_thresholds == std::vector<std::string>{"min", "percentile", "max"};
                    ok = three ||
                         cf_colors.size() == (kind == CondKind::DataBar ? 1 : 2) && cf_thresholds == std::vector<std::string>{"min", "max"};
                } else if (cf_type == "cellIs") {
                    static const std::map<std::string, std::string> kOps = {
                        {"equal", ""}, {"notEqual", "<>"}, {"greaterThan", ">"}, {"greaterThanOrEqual", ">="},
                        {"lessThan", "<"}, {"lessThanOrEqual", "<="}};
                    auto it = kOps.find(cf_op);
                    if (it == kOps.end() || f.empty()) ok = false;
                    else crit = it->second + operand;
                } else if (cf_type == "containsText" && !cf_text.empty()) {
                    crit = "*" + cf_text + "*";
                } else if (cf_type == "containsBlanks") {
                    crit = "";
                } else if (cf_type == "notContainsBlanks") {
                    crit = "<>";
                } else if (cf_type == "expression" && !cf_ranges.empty() &&
                           ascii_upper(f).starts_with("COUNTIF(" + cf_ranges.front().first.to_a1() + ",\"") && f.size() > 4 &&
                           f.compare(f.size() - 4, 4, "\")>0") == 0 && f.find('"') != std::string::npos) {
                    // COUNTIF(<cell>,"<criterion>")>0 - the form AegisSheet writes for wildcard rules
                    const size_t q1 = f.find('"');
                    std::string inner = f.substr(q1 + 1, f.size() - 4 - (q1 + 1));
                    for (size_t k = 0; k < inner.size(); ++k) {
                        crit.push_back(inner[k]);
                        if (inner[k] == '"' && k + 1 < inner.size() && inner[k + 1] == '"') ++k;
                    }
                } else if (cf_type == "expression") {
                    kind = CondKind::Formula;
                    crit = "=" + formula_from_ooxml(f);
                    ok = FormulaCompiler::compile(crit)->compile_ok;
                } else {
                    ok = false;
                }
                if (!ok) {
                    rep.warnings.push_back(sheet_name + ": conditional format rule '" + cf_type + "' is not supported and was skipped");
                } else {
                    CellStyle st = (cf_dxf >= 0 && static_cast<size_t>(cf_dxf) < dxf_style.size()) ? dxf_style[static_cast<size_t>(cf_dxf)] : CellStyle{};
                    if (st.is_default()) st.fill_color = 0xFFC7CE;
                    if (!cf_colors.empty()) st.fill_color = cf_colors.back();
                    for (const auto& [ra, rb] : cf_ranges) {
                        auto expression = kind == CondKind::Formula
                                              ? offset_formula(crit, int64_t(ra.row) - int64_t(cf_ranges.front().first.row),
                                                               int64_t(ra.col) - cf_ranges.front().first.col)
                                              : crit;
                        sh->cond_rules.push_back({ra, rb, expression, st, kind, cf_colors.empty() ? 0xFFFFFFU : cf_colors.front()});
                        if (cf_colors.size() == 3) sh->cond_rules.back().midpoint_color = cf_colors[1];
                    }
                }
            }
        };
        h.on_text = [&](std::string_view text) {
            if (in_v) v_text.append(text);
            else if (in_f) f_text.append(text);
            else if (in_is_t) is_text += xml_unescape(text);
            else if (in_cf_formula) cf_formula.append(text);
            else if (dv_field == 1) dv_f1.append(text);
            else if (dv_field == 2) dv_f2.append(text);
        };
        if (!sax_parse(*xml, h, err)) return fail(sheet_name + ": " + err);
        if (limit_hit) {
            rep.warnings.push_back("Cell limit reached (" + std::to_string(opts.max_cells) + "); remaining cells skipped");
        }

        sh->max_row = max_row;
        // Hidden rows below an AutoFilter header are the filter's own; the others were hidden by hand
        for (uint64_t r : hidden_rows_seen) {
            if (sh->filter.active && r > sh->filter.header_row) continue;
            sh->hidden_rows.insert(r);
        }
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

        // Read the worksheet's implicit PivotTable relationships and chart drawing.
        {
            const std::string& sheet_path = rt->second;
            const std::string sheet_dir = sheet_path.substr(0, sheet_path.rfind('/') + 1);
            const std::string sheet_file = sheet_path.substr(sheet_dir.size());
            auto rels_of = [&](const std::string& dir, const std::string& file, std::vector<std::string>* pivots = nullptr) {
                std::map<std::string, std::string> m;
                std::string rp = dir + "_rels/" + file + ".rels";
                if (!zip.has(rp)) return m;
                if (auto rx = read_part(rp)) {
                    SaxHandler rh;
                    rh.on_start = [&](std::string_view nm, const XmlAttrs& a, bool) {
                        if (nm != "Relationship") return;
                        const std::string* id = attr(a, "Id");
                        const std::string* tg = attr(a, "Target");
                        if (id && tg) {
                            m[*id] = resolve_part(dir,*tg);
                            const auto* type=attr(a,"Type");
                            if (pivots && type && type->ends_with("/pivotTable")) pivots->push_back(m[*id]);
                        }
                    };
                    std::string e2;
                    sax_parse(*rx, rh, e2);
                }
                return m;
            };
            std::vector<std::string> pivot_paths;
            auto srels = rels_of(sheet_dir,sheet_file,&pivot_paths);
            for (const auto& [rid, part] : srels) {
                // Excel tables: keep the look of the built-in table style and the filter buttons
                if (part.find("/tables/") == std::string::npos || !zip.has(part)) continue;
                auto tx = read_part(part);
                if (!tx) continue;
                std::string ref, style_name;
                bool header = true, stripes = true, has_filter = false;
                uint64_t totals = 0;
                SaxHandler tbh;
                tbh.on_start = [&](std::string_view nm, const XmlAttrs& a, bool) {
                    if (nm == "table") {
                        if (const auto* v = attr(a, "ref")) ref = *v;
                        if (const auto* v = attr(a, "headerRowCount")) header = *v != "0";
                        if (const auto* v = attr(a, "totalsRowCount")) totals = std::strtoull(v->c_str(), nullptr, 10);
                    } else if (nm == "autoFilter") {
                        has_filter = true;
                    } else if (nm == "tableStyleInfo") {
                        if (const auto* v = attr(a, "name")) style_name = *v;
                        if (const auto* v = attr(a, "showRowStripes")) stripes = *v != "0" && *v != "false";
                    }
                };
                std::string te;
                if (!sax_parse(*tx, tbh, te)) continue;
                auto blk = parse_range(ref);
                if (!blk || blk->second.col >= 1024 || blk->second.row >= 1048576) continue;
                if (!theme_acc) {
                    std::optional<std::string> theme_xml;
                    if (zip.has("xl/theme/theme1.xml")) theme_xml = read_part("xl/theme/theme1.xml");
                    theme_acc = theme_accents(theme_xml);
                }
                CellCoord body_end = blk->second;
                if (totals > 0 && body_end.row >= totals) body_end.row -= totals; // the totals row keeps its own style
                apply_table_look(*sh, blk->first, body_end, header, stripes, table_look(style_name, *theme_acc));
                if (header && has_filter && !sh->filter.active)
                    sh->filter = AutoFilter{true, blk->first.row, blk->first.col, blk->second.col, {}};
            }
            if (!hyperlink_refs.empty()) {
                // External hyperlink targets (only web and mail links are kept)
                std::map<std::string, std::string> external;
                const std::string rp = sheet_dir + "_rels/" + sheet_file + ".rels";
                if (zip.has(rp))
                    if (auto rx = read_part(rp)) {
                        SaxHandler rh;
                        rh.on_start = [&](std::string_view nm, const XmlAttrs& a, bool) {
                            if (nm != "Relationship") return;
                            const auto* id = attr(a, "Id");
                            const auto* tg = attr(a, "Target");
                            const auto* mode = attr(a, "TargetMode");
                            if (id && tg && mode && *mode == "External") external[*id] = xml_unescape(*tg);
                        };
                        std::string e2;
                        sax_parse(*rx, rh, e2);
                    }
                for (const auto& [ref, rid] : hyperlink_refs) {
                    auto cc = CellCoord::from_a1(ref);
                    auto it = external.find(rid);
                    if (cc && it != external.end() && cc->col < 1024 && Workbook::link_allowed(it->second)) sh->links[*cc] = it->second;
                }
            }
            if (!pivot_paths.empty()) {
                for (const auto& path : pivot_paths) {
                    PivotTable p;
                    auto xml_table = read_part(path);
                    if (!xml_table) return fail(err);
                    bool in_rows = false, supported = true, location = false, source = false;
                    std::vector<int> rows, measures;
                    SaxHandler th;
                    th.on_start = [&](std::string_view tag, const XmlAttrs& a, bool) {
                        auto val = [&](const char* key) {
                            auto v = attr(a, key);
                            return v ? *v : std::string{};
                        };
                        if (tag == "pivotTableDefinition")
                            p.name = val("name");
                        else if (tag == "location") {
                            if (auto b = parse_range(val("ref"))) {
                                p.output = {b->first, b->second};
                                location = true;
                            }
                        } else if (tag == "rowFields")
                            in_rows = true;
                        else if (in_rows && tag == "field")
                            rows.push_back(std::atoi(val("x").c_str()));
                        else if (tag == "colFields" || tag == "pageFields" || tag == "filters" || tag == "pivotArea")
                            supported = false;
                        else if (tag == "dataField") {
                            measures.push_back(std::atoi(val("fld").c_str()));
                            p.caption = val("name");
                            auto op = val("subtotal");
                            if (op == "average")
                                p.op = PivotOp::Average;
                            else if (op == "count")
                                p.op = PivotOp::Count;
                            else if (!op.empty() && op != "sum")
                                supported = false;
                        }
                    };
                    th.on_end = [&](std::string_view tag) {
                        if (tag == "rowFields") in_rows = false;
                    };
                    if (!sax_parse(*xml_table, th, err)) return fail(err);
                    auto dir = path.substr(0, path.rfind('/') + 1);
                    auto cache_rels = rels_of(dir, path.substr(dir.size()));
                    for (const auto& [rid, cache_path] : cache_rels) {
                        auto cache_xml = read_part(cache_path);
                        if (!cache_xml) continue;
                        SaxHandler ch;
                        ch.on_start = [&](std::string_view tag, const XmlAttrs& a, bool) {
                            if (tag != "worksheetSource" || !attr(a, "sheet") || !attr(a, "ref")) return;
                            if (auto b = parse_range(*attr(a, "ref"))) {
                                p.source_sheet = *attr(a, "sheet");
                                p.source = {b->first, b->second};
                                source = true;
                            }
                        };
                        if (!sax_parse(*cache_xml, ch, err)) return fail(err);
                    }
                    if (supported && source && location && rows.size() == 1 && measures.size() == 1 && rows.front() >= 0 &&
                        measures.front() >= 0 && p.source.end.col < 1024 && p.source.end.row < 1048576 && p.output.end.col < 1024 &&
                        p.output.end.row < 1048576 && p.output.end.col == p.output.start.col + 1 &&
                        uint32_t(rows.front()) <= p.source.end.col - p.source.start.col &&
                        uint32_t(measures.front()) <= p.source.end.col - p.source.start.col) {
                        p.group_col = p.source.start.col + rows.front();
                        p.value_col = p.source.start.col + measures.front();
                        sh->pivots.push_back(std::move(p));
                    } else
                        rep.warnings.push_back(sheet_name + ": unsupported pivot layout; only displayed cells were imported");
                }
            }
            if (auto dit = srels.find(drawing_rid); dit != srels.end() && zip.has(dit->second)) {
                const std::string ddir = dit->second.substr(0, dit->second.rfind('/') + 1);
                auto drels = rels_of(ddir, dit->second.substr(ddir.size()));
                if (auto dx = read_part(dit->second)) {
                    struct Anchor { CellCoord from{}, to{}; std::string rid; uint32_t width=0,height=0; };
                    std::vector<Anchor> anchors;
                    Anchor cur_a;
                    int in_from = 0, in_to = 0;
                    std::string field, txt;
                    SaxHandler dh;
                    dh.on_start = [&](std::string_view nm, const XmlAttrs& a, bool) {
                        if (nm == "twoCellAnchor" || nm == "oneCellAnchor") cur_a = Anchor{};
                        else if (nm == "ext" && attr(a, "cx") && attr(a, "cy")) {
                            double w = std::atof(attr(a, "cx")->c_str()) / 9525, h = std::atof(attr(a, "cy")->c_str()) / 9525;
                            if (w > 0 && h > 0) {
                                cur_a.width = uint32_t(std::clamp(std::round(w), 160., 2000.));
                                cur_a.height = uint32_t(std::clamp(std::round(h), 120., 1500.));
                            }
                        } else if (nm == "from")
                            in_from = 1;
                        else if (nm == "to") in_to = 1;
                        else if ((in_from || in_to) && (nm == "col" || nm == "row")) { field = std::string(nm); txt.clear(); }
                        else if (nm == "chart") { if (const auto* id = attr(a, "id")) cur_a.rid = *id; }
                    };
                    dh.on_text = [&](std::string_view t) { if (!field.empty()) txt.append(t); };
                    dh.on_end = [&](std::string_view nm) {
                        if (!field.empty() && nm == field) {
                            uint64_t v = std::strtoull(txt.c_str(), nullptr, 10);
                            CellCoord& tgt = in_from ? cur_a.from : cur_a.to;
                            if (field == "col") tgt.col = static_cast<uint32_t>(std::min<uint64_t>(v, 1023));
                            else tgt.row = v;
                            field.clear();
                        } else if (nm == "from") in_from = 0;
                        else if (nm == "to") in_to = 0;
                        else if ((nm == "twoCellAnchor" || nm == "oneCellAnchor") && !cur_a.rid.empty()) anchors.push_back(cur_a);
                    };
                    std::string e3;
                    sax_parse(*dx, dh, e3);
                    for (const auto& an : anchors) {
                        auto cit = drels.find(an.rid);
                        if (cit == drels.end()) continue;
                        auto cx = read_part(cit->second);
                        if (!cx) continue;
                        ChartSpec ch;
                        ch.anchor = an.from;
                        ch.width_px = static_cast<uint32_t>(std::clamp<int64_t>(static_cast<int64_t>((an.to.col > an.from.col ? an.to.col - an.from.col : 5) * 110), 240, 1600));
                        ch.height_px = static_cast<uint32_t>(std::clamp<int64_t>(static_cast<int64_t>((an.to.row > an.from.row ? an.to.row - an.from.row : 14) * 20), 160, 1200));
                        if (an.width && an.height) { ch.width_px=an.width; ch.height_px=an.height; }
                        bool found_type = false, in_dlbls = false, saw_legend = false;
                        std::string cur_f, title, cur_ref_kind;
                        bool in_series = false, literal = false, in_tx = false, referenced = false;
                        std::string series_name;
                        bool in_title = false, in_f_el = false;
                        std::vector<std::pair<std::string, std::string>> refs; // (kind tx/cat/val, ref)
                        SaxHandler chh;
                        chh.on_start = [&](std::string_view nm, const XmlAttrs& a, bool) {
                            if (nm == "ser") { in_series = true; referenced = false; series_name.clear(); }
                            if (nm == "tx" && in_series) in_tx = true;
                            if (in_tx && nm == "strRef") referenced = true;
                            if (in_tx && nm == "v" && !referenced) literal = true;
                            if (!found_type) {
                                if (nm == "barChart" || nm == "bar3DChart") { ch.type = ChartType::Column; found_type = true; }
                                else if (nm == "lineChart" || nm == "line3DChart") { ch.type = ChartType::Line; found_type = true; }
                                else if (nm == "areaChart" || nm == "area3DChart") { ch.type = ChartType::Area; found_type = true; }
                                else if (nm == "doughnutChart") { ch.type = ChartType::Doughnut; found_type = true; }
                                else if (nm == "pieChart" || nm == "pie3DChart") { ch.type = ChartType::Pie; found_type = true; }
                            }
                            if (nm == "barDir") { if (const auto* v = attr(a, "val"); v && *v == "bar") ch.type = ChartType::Bar; }
                            else if (nm == "grouping") {
                                if (const auto* v = attr(a, "val"); v && (*v == "stacked" || *v == "percentStacked") && ch.type == ChartType::Column)
                                    ch.type = ChartType::StackedColumn;
                            }
                            else if (nm == "dLbls") in_dlbls = true;
                            else if (in_dlbls && nm == "showVal") {
                                if (const auto* v = attr(a, "val"); !v || *v != "0") ch.show_data_labels = true;
                            }
                            else if (nm == "legend") saw_legend = true;
                            else if (nm == "title") in_title = true;
                            else if (nm == "tx" || nm == "cat" || nm == "val") cur_ref_kind = std::string(nm);
                            else if (nm == "f") { in_f_el = true; cur_f.clear(); }
                        };
                        chh.on_text = [&](std::string_view t) {
                            if (literal) series_name += xml_unescape(t);
                            if (in_f_el) cur_f.append(t);
                            else if (in_title) title += xml_unescape(t);
                        };
                        chh.on_end = [&](std::string_view nm) {
                            if (nm == "ser") { in_series = false; ch.series_names.push_back(series_name); }
                            if (nm == "tx") in_tx = false;
                            if (nm == "v") literal = false;
                            if (nm == "title") in_title = false;
                            else if (nm == "dLbls") in_dlbls = false;
                            else if (nm == "f") {
                                in_f_el = false;
                                if (!in_title) refs.emplace_back(cur_ref_kind, xml_unescape(cur_f));
                            }
                        };
                        std::string e4;
                        sax_parse(*cx, chh, e4);
                        if (!saw_legend) ch.show_legend = false;
                        ch.title = std::string(trim_sv(title));
                        std::optional<std::pair<CellCoord, CellCoord>> block;
                        auto widen = [&](const std::pair<CellCoord, CellCoord>& r) {
                            if (!block) { block = r; return; }
                            block->first.row = std::min(block->first.row, r.first.row);
                            block->first.col = std::min(block->first.col, r.first.col);
                            block->second.row = std::max(block->second.row, r.second.row);
                            block->second.col = std::max(block->second.col, r.second.col);
                        };
                        for (const auto& [kind, ref] : refs) {
                            if (auto r = parse_range(ref)) {
                                widen(*r);
                                // A series whose values run along one row: Excel's "series in rows"
                                if (kind == "val" && r->first.row == r->second.row && r->first.col < r->second.col)
                                    ch.switch_row_col = true;
                            }
                        }
                        if (!block) continue;
                        ch.data_start = block->first;
                        ch.data_end = block->second;
                        sh->charts.push_back(std::move(ch));
                    }
                }
            }
        }
    }

    if (rep.formulas_as_values > 5) {
        rep.warnings.push_back(std::to_string(rep.formulas_as_values - 5) + " more unsupported formulas were imported as values");
    }
    for (const auto& name : rep.sheets)
        for (auto& p : wb.get_sheet(name)->pivots)
            if (imported_names.contains(p.source_sheet)) p.source_sheet = imported_names.at(p.source_sheet);
    if (import_workbook) {
        wb.vba_project = std::move(vba);
        wb.code_name = std::move(workbook_code_name);
    }
    wb.rebuild_dag_and_recalc_all();

    // Row 1 of a sheet exported with named columns holds those names, not data: give them back
    // to the schema and remove the row, shifting formulas, merges, rules, panes and charts the
    // same way a row deletion does. Without this every round trip added a row of headers.
    const size_t undo_before = wb.undo_depth();
    for (const auto& name : header_sheets_imported) {
        Sheet* sh = wb.get_sheet(name);
        if (!sh) continue;
        std::vector<std::string> headers;
        for (auto& col : sh->columns) headers.push_back(col.get_value(0).to_display_string(false));
        std::string derr;
        if (!wb.delete_rows(name, {0}, derr)) {
            rep.warnings.push_back("Sheet '" + name + "': the header row was kept as data (" + derr + ")");
            continue;
        }
        sh = wb.get_sheet(name);
        for (size_t c = 0; c < sh->columns.size() && c < headers.size(); ++c) {
            const std::string h(trim_sv(headers[c]));
            if (!h.empty()) sh->columns[c].schema.name = h;
        }
    }
    wb.truncate_undo(undo_before);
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
    static const std::map<std::string, std::string> kFuture = {
        {"ANCHORARRAY", "_xlfn.ANCHORARRAY"}, {"XLOOKUP", "_xlfn.XLOOKUP"}, {"IFS", "_xlfn.IFS"}, {"SWITCH", "_xlfn.SWITCH"}, {"CONCAT", "_xlfn.CONCAT"},
        {"TEXTJOIN", "_xlfn.TEXTJOIN"}, {"MAXIFS", "_xlfn.MAXIFS"}, {"MINIFS", "_xlfn.MINIFS"}, {"IFNA", "_xlfn.IFNA"},
        {"XOR", "_xlfn.XOR"}, {"DAYS", "_xlfn.DAYS"}, {"STDEV.S", "_xlfn.STDEV.S"}, {"STDEV.P", "_xlfn.STDEV.P"},
        {"VAR.S", "_xlfn.VAR.S"}, {"VAR.P", "_xlfn.VAR.P"}, {"CEILING.MATH", "_xlfn.CEILING.MATH"},
        {"FLOOR.MATH", "_xlfn.FLOOR.MATH"}, {"SORT", "_xlfn._xlws.SORT"}, {"FILTER", "_xlfn._xlws.FILTER"},
        {"SORTBY", "_xlfn.SORTBY"}, {"UNIQUE", "_xlfn.UNIQUE"}, {"SEQUENCE", "_xlfn.SEQUENCE"},
        {"LET", "_xlfn.LET"}, {"LAMBDA", "_xlfn.LAMBDA"}, {"AGGREGATE", "_xlfn.AGGREGATE"},
        {"MODE.SNGL", "_xlfn.MODE.SNGL"}, {"PERCENTILE.INC", "_xlfn.PERCENTILE.INC"},
        {"PERCENTILE.EXC", "_xlfn.PERCENTILE.EXC"}, {"QUARTILE.INC", "_xlfn.QUARTILE.INC"},
        {"QUARTILE.EXC", "_xlfn.QUARTILE.EXC"}};
    const std::set<std::string> params = lambda_parameter_names(f);
    std::string out;
    const auto expanded = rewrite_formula_refs(f, [](const ParsedRef& ref) { return ref; }, true);
    f = expanded;
    out.reserve(f.size() + 16);
    size_t i = 0;
    while (i < f.size()) {
        char c = f[i];
        if (c == '"' || c == '\'') {
            size_t j = quoted_end(f, i);
            out.append(f.substr(i, j - i));
            i = j;
            continue;
        }
        if (std::isalpha(static_cast<unsigned char>(c)) || c == '_') {
            size_t j = i;
            while (j < f.size() && (std::isalnum(static_cast<unsigned char>(f[j])) || f[j] == '_' || f[j] == '.')) ++j;
            std::string word(f.substr(i, j - i));
            std::string up = ascii_upper(word);
            const bool sheet_prefix = j < f.size() && (f[j] == '!' || f[j] == '[');
            if (!sheet_prefix && params.contains(up)) {
                word = "_xlpm." + word;
            } else if (j < f.size() && f[j] == '(') {
                if (up == "AVG") word = "AVERAGE";
                else if (auto fit = kFuture.find(up); fit != kFuture.end()) word = fit->second;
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

// ---- Excel style registry: number formats, fonts, fills, cell formats, differential formats ----
class StyleBook {
public:
    StyleBook() {
        fonts_.push_back(Font{}); // 0 default
        fills_.push_back(std::nullopt); // 0 none
        fills_.push_back(std::nullopt); // 1 gray125 (required placeholder)
        xfs_.push_back(Xf{});
    }

    int numfmt(const std::string& code) {
        static const std::map<std::string, int> kBuiltin = {
            {"0", 1}, {"0.00", 2}, {"#,##0", 3}, {"#,##0.00", 4}, {"0%", 9}, {"0.00%", 10}, {"0.00E+00", 11}};
        if (code.empty()) return 0;
        if (auto it = kBuiltin.find(code); it != kBuiltin.end()) return it->second;
        if (auto it = custom_ids_.find(code); it != custom_ids_.end()) return it->second;
        int id = 164 + static_cast<int>(custom_.size());
        custom_.push_back(code);
        custom_ids_[code] = id;
        return id;
    }

    int font(bool b, bool i, bool u, std::optional<uint32_t> color, std::string family = {}, int tenths = 0) {
        Font f{b, i, u, color, std::move(family), tenths};
        for (size_t k = 0; k < fonts_.size(); ++k) if (fonts_[k] == f) return static_cast<int>(k);
        fonts_.push_back(f);
        return static_cast<int>(fonts_.size() - 1);
    }

    int fill(std::optional<uint32_t> color) {
        if (!color) return 0;
        for (size_t k = 2; k < fills_.size(); ++k) if (fills_[k] == color) return static_cast<int>(k);
        fills_.push_back(color);
        return static_cast<int>(fills_.size() - 1);
    }

    int xf(int nf, int fo, int fi, HAlign al, int borders, bool wrap = false) {
        Xf x{nf, fo, fi, al, borders, wrap};
        if (auto it = xf_ids_.find(x.key()); it != xf_ids_.end()) return it->second;
        xfs_.push_back(x);
        int id = static_cast<int>(xfs_.size() - 1);
        xf_ids_[x.key()] = id;
        return id;
    }

    // Cell format for a value with an optional explicit style
    int for_cell(const CellStyle* st, const CellValue& v, bool header = false) {
        int nf = 0;
        if (st && !st->num_format.empty()) nf = numfmt(st->num_format);
        else if (v.is_date()) nf = numfmt(std::get<IsoDate>(v.data).has_time() ? "yyyy\\-mm\\-dd\\ hh:mm:ss" : "yyyy\\-mm\\-dd");
        else if (v.is_numeric() && !v.unit.to_string().empty()) {
            std::string esc;
            for (char ch : v.unit.to_string()) esc += (ch == '"') ? std::string("\\\"") : std::string(1, ch);
            nf = numfmt("General\" " + esc + "\"");
        }
        int fo = 0, fi = 0;
        HAlign al = HAlign::General;
        if (st) {
            fo = font(st->bold || header, st->italic, st->underline, st->font_color, st->font_name, st->font_tenths);
            fi = fill(st->fill_color);
            al = st->align;
        } else if (header) {
            fo = font(true, false, false, std::nullopt);
        }
        int border = 0;
        if (st && st->borders) {
            const BorderFormat& format = *st;
            auto [it, added] = border_ids_.emplace(format, static_cast<int>(border_formats_.size()));
            if (added) border_formats_.push_back(format);
            border = it->second;
        }
        return xf(nf, fo, fi, al, border, st && st->wrap);
    }

    int dxf(const CellStyle& st) {
        for (size_t k = 0; k < dxfs_.size(); ++k) if (dxfs_[k] == st) return static_cast<int>(k);
        dxfs_.push_back(st);
        return static_cast<int>(dxfs_.size() - 1);
    }

    [[nodiscard]] std::string xml() const {
        auto hex = [](uint32_t c) {
            char b[16];
            std::snprintf(b, sizeof(b), "FF%06X", c & 0xFFFFFF);
            return std::string(b);
        };
        std::string s = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                        "<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">";
        if (!custom_.empty()) {
            s += "<numFmts count=\"" + std::to_string(custom_.size()) + "\">";
            for (size_t i = 0; i < custom_.size(); ++i) {
                s += "<numFmt numFmtId=\"" + std::to_string(164 + i) + "\" formatCode=\"" + xml_escape(custom_[i], true) + "\"/>";
            }
            s += "</numFmts>";
        }
        auto font_xml = [&](const Font& f, bool with_name) {
            std::string x = "<font>";
            if (f.b) x += "<b/>";
            if (f.i) x += "<i/>";
            if (f.u) x += "<u/>";
            if (with_name) x += "<sz val=\"" + std::to_string(f.tenths ? f.tenths / 10.0 : 11.0) + "\"/>";
            if (f.color) x += "<color rgb=\"" + hex(*f.color) + "\"/>";
            if (with_name) x += "<name val=\"" + xml_escape(f.family.empty() ? "Malgun Gothic" : f.family) + "\"/><family val=\"2\"/>";
            return x + "</font>";
        };
        s += "<fonts count=\"" + std::to_string(fonts_.size()) + "\">";
        for (const auto& f : fonts_) s += font_xml(f, true);
        s += "</fonts><fills count=\"" + std::to_string(fills_.size()) + "\">"
             "<fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill>";
        for (size_t k = 2; k < fills_.size(); ++k) {
            s += "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"" + hex(*fills_[k]) + "\"/><bgColor indexed=\"64\"/></patternFill></fill>";
        }
        s += "</fills><borders count=\"" + std::to_string(border_formats_.size()) + "\">";
        for (const auto& format : border_formats_) {
            s += "<border>";
            size_t side_id = 0;
            for (std::string side : {"left", "right", "top", "bottom"}) {
                const auto& pen = format.pens[side_id];
                if (format.borders & (1 << side_id)) {
                    s += "<" + side + " style=\"" + std::string(border_patterns.at(pen.pattern)) + "\">";
                    s += pen.rgb ? "<color rgb=\"" + hex(*pen.rgb) + "\"/>" : "<color auto=\"1\"/>";
                    s += "</" + side + ">";
                } else
                    s += "<" + side + "/>";
                ++side_id;
            }
            s += "<diagonal/></border>";
        }
        s += "</borders>"
             "<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>";
        s += "<cellXfs count=\"" + std::to_string(xfs_.size()) + "\">";
        static const char* kAlign[] = {"", "left", "center", "right"};
        for (const auto& x : xfs_) {
            s += "<xf numFmtId=\"" + std::to_string(x.nf) + "\" fontId=\"" + std::to_string(x.fo) + "\" fillId=\"" + std::to_string(x.fi) +
                 "\" borderId=\"" + std::to_string(x.borders) + "\" xfId=\"0\"";
            if (x.borders) s += " applyBorder=\"1\"";
            if (x.nf) s += " applyNumberFormat=\"1\"";
            if (x.fo) s += " applyFont=\"1\"";
            if (x.fi) s += " applyFill=\"1\"";
            if (x.al != HAlign::General || x.wrap) {
                s += " applyAlignment=\"1\"><alignment";
                if (x.al != HAlign::General) s += " horizontal=\"" + std::string(kAlign[static_cast<int>(x.al)]) + "\"";
                if (x.wrap) s += " wrapText=\"1\"";
                s += "/></xf>";
            } else {
                s += "/>";
            }
        }
        s += "</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles>";
        if (!dxfs_.empty()) {
            s += "<dxfs count=\"" + std::to_string(dxfs_.size()) + "\">";
            for (const auto& d : dxfs_) {
                s += "<dxf>";
                if (d.bold || d.italic || d.underline || d.font_color) s += font_xml(Font{d.bold, d.italic, d.underline, d.font_color}, false);
                if (d.fill_color) s += "<fill><patternFill patternType=\"solid\"><bgColor rgb=\"" + hex(*d.fill_color) + "\"/></patternFill></fill>";
                s += "</dxf>";
            }
            s += "</dxfs>";
        }
        return s + "</styleSheet>";
    }

private:
    struct Font {
        bool b = false, i = false, u = false;
        std::optional<uint32_t> color;
        std::string family;
        int tenths = 0;
        bool operator==(const Font&) const = default;
    };
    struct Xf {
        int nf = 0, fo = 0, fi = 0;
        HAlign al = HAlign::General;
        int borders = 0;
        bool wrap = false;
        [[nodiscard]] std::tuple<int, int, int, HAlign, int, bool> key() const { return {nf, fo, fi, al, borders, wrap}; }
    };
    std::vector<std::string> custom_;
    std::map<std::string, int> custom_ids_;
    std::vector<Font> fonts_;
    std::vector<std::optional<uint32_t>> fills_;
    std::vector<Xf> xfs_;
    std::map<std::tuple<int, int, int, HAlign, int, bool>, int> xf_ids_;
    std::map<BorderFormat, int> border_ids_;
    std::vector<BorderFormat> border_formats_{BorderFormat{}};
    std::vector<CellStyle> dxfs_;
};

constexpr std::string_view main_ns = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
constexpr std::string_view office_rels = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
std::string rel_element(const std::string& id, const std::string& kind, const std::string& target) {
    return "<Relationship Id=\"" + id + "\" Type=\"" + std::string(office_rels) + "/" + kind + "\" Target=\"" + target + "\"/>";
}
std::string rel_document(const std::string& body) {
    return "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">" + body + "</Relationships>";
}
std::string pivot_item(const CellValue& value) {
    if (value.is_empty()) return "<m/>";
    std::string tag = value.is_numeric() ? "n" : value.is_bool() ? "b" : value.is_error() ? "e" : value.is_date() ? "d" : "s";
    std::string v = value.is_numeric() ? format_double_roundtrip(*value.as_double())
                    : value.is_bool()  ? (std::get<bool>(value.data) ? "1" : "0")
                                       : value.to_display_string(false);
    if (value.is_date()) v += "T00:00:00";
    return "<" + tag + " v=\"" + xml_escape(v, true) + "\"/>";
}

struct PivotPackage {
    std::string types, caches, workbook_rels;
    unsigned count = 0;

    std::string add(ZipWriter& zip, const Sheet& src, const std::string& excel_name,
                    const PivotTable& p, uint64_t src_shift, uint64_t dst_shift) {
        const std::string n = std::to_string(++count);
        const std::string ns = " xmlns=\"" + std::string(main_ns) + "\"";
        const auto a = p.source.start, b = p.source.end;
        const auto width = b.col - a.col + 1;
        std::vector<std::map<std::string, size_t>> lookup(width);
        std::vector<std::vector<std::string>> items(width);
        std::string records;
        for (uint64_t r = a.row + 1; r <= b.row; ++r) {
            records += "<r>";
            for (uint32_t c = a.col; c <= b.col; ++c) {
                auto i = c - a.col;
                auto item = pivot_item(src.columns[c].get_value(r));
                auto [it, fresh] = lookup[i].emplace(item, items[i].size());
                if (fresh) items[i].push_back(std::move(item));
                records += c == p.group_col ? "<x v=\"" + std::to_string(it->second) + "\"/>" : items[i][it->second];
            }
            records += "</r>";
        }
        std::string fields, cache_fields, row_items;
        std::set<std::string> used;
        for (uint32_t c = a.col; c <= b.col; ++c) {
            auto base = src.columns[c].get_value(a.row).to_display_string(false);
            if (base.empty()) base = "Field" + std::to_string(c - a.col + 1);
            std::string name = base;
            for (int k = 2; !used.insert(ascii_upper(name)).second; ++k)
                name = base + std::to_string(k);
            const auto& values = items[c - a.col];
            std::set<char> kinds;
            for (const auto& v : values)
                kinds.insert(v[1]);
            auto flag = [](std::string key, bool on) { return " " + key + "=\"" + (on ? "1" : "0") + "\""; };
            cache_fields +=
                "<cacheField numFmtId=\"0\" name=\"" + xml_escape(name, true) + "\"><sharedItems count=\"" +
                std::to_string(c == p.group_col ? values.size() : 0) + "\"" + flag("containsBlank", kinds.contains('m')) +
                flag("containsString", kinds.contains('s')) + flag("containsNumber", kinds.contains('n')) +
                flag("containsDate", kinds.contains('d')) + flag("containsNonDate", kinds.size() != 1 || !kinds.contains('d')) +
                flag("containsSemiMixedTypes", kinds.contains('s') || kinds.contains('b') || kinds.contains('e') || kinds.contains('m')) +
                flag("containsMixedTypes", kinds.size() > 1) + ">";
            if (c == p.group_col)
                for (const auto& v : values)
                    cache_fields += v;
            cache_fields += "</sharedItems></cacheField>";
            if (c == p.group_col) {
                fields += "<pivotField axis=\"axisRow\" showAll=\"0\"><items count=\"" + std::to_string(values.size() + 1) + "\">";
                for (size_t i = 0; i < values.size(); ++i) {
                    fields += "<item x=\"" + std::to_string(i) + "\"/>";
                    row_items += "<i><x v=\"" + std::to_string(i) + "\"/></i>";
                }
                fields += "<item t=\"default\"/></items></pivotField>";
            } else
                fields += c == p.value_col ? "<pivotField dataField=\"1\" showAll=\"0\"/>" : "<pivotField showAll=\"0\"/>";
        }
        const auto rows = std::to_string(b.row - a.row), cols = std::to_string(width);
        const auto ref = CellCoord{a.row + src_shift, a.col}.to_a1() + ":" + CellCoord{b.row + src_shift, b.col}.to_a1();
        const auto start = p.output.start;
        const auto groups = items[p.group_col - a.col].size();
        const auto loc = CellCoord{start.row + dst_shift, start.col}.to_a1() + ":" +
                         CellCoord{start.row + dst_shift + groups + 1, start.col + 1}.to_a1();
        const std::string op = p.op == PivotOp::Average ? "average" : p.op == PivotOp::Count ? "count" : "sum";
        auto part = [&](std::string dir, std::string kind, std::string content) {
            auto file = kind + n + ".xml";
            zip.add("xl/" + dir + "/" + file, content);
            types += "<Override PartName=\"/xl/" + dir + "/" + file +
                     "\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml." + kind + "+xml\"/>";
            return file;
        };
        auto data = part("pivotCache", "pivotCacheRecords",
                         "<pivotCacheRecords" + ns + " count=\"" + rows + "\">" + records + "</pivotCacheRecords>");
        auto cache =
            part("pivotCache", "pivotCacheDefinition",
                 "<pivotCacheDefinition" + ns + " xmlns:r=\"" + std::string(office_rels) +
                     "\" r:id=\"records\" minRefreshableVersion=\"3\" createdVersion=\"3\" refreshedVersion=\"6\" recordCount=\"" + rows +
                     "\"><cacheSource type=\"worksheet\"><worksheetSource ref=\"" + ref + "\" sheet=\"" + xml_escape(excel_name, true) +
                     "\"/></cacheSource><cacheFields count=\"" + cols + "\">" + cache_fields + "</cacheFields></pivotCacheDefinition>");
        auto table =
            part("pivotTables", "pivotTable",
                 "<pivotTableDefinition" + ns + " name=\"" + xml_escape(p.name, true) + "\" cacheId=\"" + n +
                     "\" dataCaption=\"Values\" createdVersion=\"3\" updatedVersion=\"3\"><location ref=\"" + loc +
                     "\" firstHeaderRow=\"1\" firstDataRow=\"1\" firstDataCol=\"1\"/><pivotFields count=\"" + cols + "\">" + fields +
                     "</pivotFields><rowFields count=\"1\"><field x=\"" + std::to_string(p.group_col - a.col) +
                     "\"/></rowFields><rowItems count=\"" + std::to_string(groups + 1) + "\">" + row_items +
                     "<i t=\"grand\"><x/></i></rowItems><colItems count=\"1\"><i/></colItems><dataFields count=\"1\"><dataField name=\"" +
                     xml_escape(p.caption, true) + "\" fld=\"" + std::to_string(p.value_col - a.col) + "\" subtotal=\"" + op +
                     "\"/></dataFields><pivotTableStyleInfo name=\"PivotStyleLight16\" showRowHeaders=\"1\" "
                     "showColHeaders=\"1\"/></pivotTableDefinition>");
        zip.add("xl/pivotTables/_rels/" + table + ".rels",
                rel_document(rel_element("cache", "pivotCacheDefinition", "../pivotCache/" + cache)));
        zip.add("xl/pivotCache/_rels/" + cache + ".rels", rel_document(rel_element("records", "pivotCacheRecords", data)));
        workbook_rels += rel_element("cache" + n, "pivotCacheDefinition", "pivotCache/" + cache);
        caches += "<pivotCache cacheId=\"" + n + "\" r:id=\"cache" + n + "\"/>";
        return rel_element("pivot" + n, "pivotTable", "../pivotTables/" + table);
    }
};

std::string abs_ref(CellCoord c) {
    std::string a = CellCoord{0, c.col}.to_a1();
    while (!a.empty() && std::isdigit(static_cast<unsigned char>(a.back()))) a.pop_back();
    return "$" + a + "$" + std::to_string(c.row + 1);
}

std::string sheet_ref(const std::string& sheet, CellCoord a, CellCoord b) {
    std::string q = "'";
    for (char ch : sheet) q += (ch == '\'') ? std::string("''") : std::string(1, ch);
    q += "'!" + abs_ref(a);
    if (!(a == b)) q += ":" + abs_ref(b);
    return q;
}

std::string criterion_operand_formula(const std::string& operand) {
    if (auto d = [&]() -> std::optional<double> {
            double v = 0.0;
            auto [p, ec] = std::from_chars(operand.data(), operand.data() + operand.size(), v);
            if (ec == std::errc{} && p == operand.data() + operand.size()) return v;
            return std::nullopt;
        }()) {
        return operand;
    }
    std::string q = "\"";
    for (char ch : operand) q += (ch == '"') ? std::string("\"\"") : std::string(1, ch);
    return q + "\"";
}

// One AegisSheet criterion -> one or more Excel cfRule elements
std::string cf_rules_xml(const std::string& criterion, int dxf_id, int& priority, CellCoord top_left) {
    std::string out;
    std::string_view rest = criterion;
    const std::string cell = CellCoord{top_left.row, top_left.col}.to_a1();
    while (true) {
        size_t bar = rest.find('|');
        std::string part(trim_sv(rest.substr(0, bar)));
        std::string op, operand = part;
        for (const char* p : {"<>", ">=", "<=", ">", "<", "="}) {
            if (part.rfind(p, 0) == 0) {
                op = p;
                operand = part.substr(std::strlen(p));
                break;
            }
        }
        const std::string pr = std::to_string(priority++);
        const std::string head = "<cfRule dxfId=\"" + std::to_string(dxf_id) + "\" priority=\"" + pr + "\" ";
        const bool wild = operand.find_first_of("*?") != std::string::npos;
        static const std::map<std::string, std::string> kOps = {
            {"", "equal"}, {"=", "equal"}, {"<>", "notEqual"}, {">", "greaterThan"}, {">=", "greaterThanOrEqual"},
            {"<", "lessThan"}, {"<=", "lessThanOrEqual"}};
        if (part.empty()) {
            out += head + "type=\"containsBlanks\"><formula>LEN(TRIM(" + cell + "))=0</formula></cfRule>";
        } else if (part == "<>") {
            out += head + "type=\"notContainsBlanks\"><formula>LEN(TRIM(" + cell + "))&gt;0</formula></cfRule>";
        } else if (!wild) {
            out += head + "type=\"cellIs\" operator=\"" + kOps.at(op) + "\"><formula>" +
                   xml_escape(criterion_operand_formula(operand)) + "</formula></cfRule>";
        } else {
            // Wildcards: COUNTIF on the cell itself has exactly AegisSheet's criterion semantics
            std::string q;
            for (char ch : part) q += (ch == '"') ? std::string("\"\"") : std::string(1, ch);
            out += head + "type=\"expression\"><formula>" + xml_escape("COUNTIF(" + cell + ",\"" + q + "\")>0") + "</formula></cfRule>";
        }
        if (bar == std::string_view::npos) break;
        rest.remove_prefix(bar + 1);
    }
    return out;
}

std::string filter_column_xml(uint32_t col_id, const std::string& criterion, const FilterClause* second) {
    std::string x = "<filterColumn colId=\"" + std::to_string(col_id) + "\">";
    const bool has_op = criterion.find_first_of("<>=") == 0;
    if (!has_op && !second) {
        x += "<filters>";
        std::string_view rest = criterion;
        while (true) {
            size_t bar = rest.find('|');
            x += "<filter val=\"" + xml_escape(std::string(trim_sv(rest.substr(0, bar))), true) + "\"/>";
            if (bar == std::string_view::npos) break;
            rest.remove_prefix(bar + 1);
        }
        x += "</filters>";
    } else {
        static const std::vector<std::pair<std::string, std::string>> kOps = {
            {"<>", "notEqual"}, {">=", "greaterThanOrEqual"}, {"<=", "lessThanOrEqual"}, {">", "greaterThan"},
            {"<", "lessThan"}, {"=", "equal"}};
        auto clause = [&](const std::string& text) {
            for (const auto& [p, name] : kOps) {
                if (text.starts_with(p))
                    return "<customFilter operator=\"" + name + "\" val=\"" + xml_escape(text.substr(p.size()), true) + "\"/>";
            }
            return "<customFilter val=\"" + xml_escape(text, true) + "\"/>";
        };
        x += second && second->conjunction ? "<customFilters and=\"1\">" : "<customFilters>";
        x += clause(criterion);
        if (second) x += clause(second->criterion);
        x += "</customFilters>";
    }
    return x + "</filterColumn>";
}

std::string chart_xml(const ChartData& cd, const std::string& sheet, const ChartSpec& ch, uint64_t shift) {
    const uint64_t r0 = ch.data_start.row + shift;
    const uint64_t first = r0 + (cd.header_row ? 1 : 0);
    const uint64_t last = ch.data_end.row + shift;
    // Series in rows (switch_row_col): each series is one row, the first column names it and the
    // header row holds the categories. Otherwise each series is one column (the default).
    const bool by_row = ch.switch_row_col;
    const uint32_t c0 = ch.data_start.col;
    const uint32_t first_c = c0 + (cd.category_col ? 1 : 0);
    const uint32_t last_c = ch.data_end.col;
    std::string sers;
    for (size_t i = 0; i < cd.series.size(); ++i) {
        const auto& s = cd.series[i];
        const uint64_t sr = s.row + shift;
        std::string ser = "<c:ser><c:idx val=\"" + std::to_string(i) + "\"/><c:order val=\"" + std::to_string(i) + "\"/>";
        const bool named_by_cell = by_row ? cd.category_col : cd.header_row;
        const auto source_index = by_row ? s.row - ch.data_start.row - cd.header_row : s.col - first_c;
        if (named_by_cell && (source_index >= ch.series_names.size() || ch.series_names[source_index].empty())) {
            const CellCoord name_at = by_row ? CellCoord{sr, c0} : CellCoord{r0, s.col};
            ser += "<c:tx><c:strRef><c:f>" + xml_escape(sheet_ref(sheet, name_at, name_at)) + "</c:f></c:strRef></c:tx>";
        } else {
            ser += "<c:tx><c:v>" + xml_escape(s.name) + "</c:v></c:tx>";
        }
        if (ch.type == ChartType::Line) ser += "<c:marker><c:symbol val=\"circle\"/></c:marker>";
        if (by_row) {
            if (cd.header_row)
                ser += "<c:cat><c:strRef><c:f>" + xml_escape(sheet_ref(sheet, {r0, first_c}, {r0, last_c})) + "</c:f></c:strRef></c:cat>";
            ser += "<c:val><c:numRef><c:f>" + xml_escape(sheet_ref(sheet, {sr, first_c}, {sr, last_c})) + "</c:f></c:numRef></c:val>";
        } else {
            if (cd.category_col)
                ser += "<c:cat><c:strRef><c:f>" + xml_escape(sheet_ref(sheet, {first, c0}, {last, c0})) + "</c:f></c:strRef></c:cat>";
            ser += "<c:val><c:numRef><c:f>" + xml_escape(sheet_ref(sheet, {first, s.col}, {last, s.col})) + "</c:f></c:numRef></c:val>";
        }
        if (ch.type == ChartType::Line) ser += "<c:smooth val=\"0\"/>";
        sers += ser + "</c:ser>";
        if (ch.type == ChartType::Pie || ch.type == ChartType::Doughnut) break; // pie/doughnut show one series
    }
    const std::string dlbls = ch.show_data_labels
        ? "<c:dLbls><c:showLegendKey val=\"0\"/><c:showVal val=\"1\"/><c:showCatName val=\"0\"/><c:showSerName val=\"0\"/><c:showPercent val=\"0\"/></c:dLbls>"
        : "";
    std::string plot;
    const std::string axes_ids = "<c:axId val=\"500000001\"/><c:axId val=\"500000002\"/>";
    const std::string grid_xml = ch.show_gridlines ? "<c:majorGridlines/>" : "";
    const std::string axes =
        "<c:catAx><c:axId val=\"500000001\"/><c:scaling><c:orientation val=\"minMax\"/></c:scaling><c:delete val=\"0\"/>"
        "<c:axPos val=\"" + std::string(ch.type == ChartType::Bar ? "l" : "b") + "\"/><c:numFmt formatCode=\"General\" sourceLinked=\"1\"/>"
        "<c:tickLblPos val=\"nextTo\"/><c:crossAx val=\"500000002\"/><c:crosses val=\"autoZero\"/><c:auto val=\"1\"/>"
        "<c:lblAlgn val=\"ctr\"/><c:lblOffset val=\"100\"/></c:catAx>"
        "<c:valAx><c:axId val=\"500000002\"/><c:scaling><c:orientation val=\"minMax\"/></c:scaling><c:delete val=\"0\"/>"
        "<c:axPos val=\"" + std::string(ch.type == ChartType::Bar ? "b" : "l") + "\"/>" + grid_xml +
        "<c:numFmt formatCode=\"General\" sourceLinked=\"1\"/><c:tickLblPos val=\"nextTo\"/><c:crossAx val=\"500000001\"/>"
        "<c:crosses val=\"autoZero\"/><c:crossBetween val=\"between\"/></c:valAx>";
    switch (ch.type) {
        case ChartType::Column:
        case ChartType::Bar:
            plot = "<c:barChart><c:barDir val=\"" + std::string(ch.type == ChartType::Bar ? "bar" : "col") +
                   "\"/><c:grouping val=\"clustered\"/><c:varyColors val=\"0\"/>" + sers + dlbls + "<c:gapWidth val=\"150\"/>" + axes_ids +
                   "</c:barChart>" + axes;
            break;
        case ChartType::StackedColumn:
            plot = "<c:barChart><c:barDir val=\"col\"/><c:grouping val=\"stacked\"/><c:varyColors val=\"0\"/>" + sers + dlbls +
                   "<c:gapWidth val=\"150\"/><c:overlap val=\"100\"/>" + axes_ids + "</c:barChart>" + axes;
            break;
        case ChartType::Line:
            plot = "<c:lineChart><c:grouping val=\"standard\"/><c:varyColors val=\"0\"/>" + sers + dlbls +
                   "<c:marker val=\"1\"/>" + axes_ids + "</c:lineChart>" + axes;
            break;
        case ChartType::Area:
            plot = "<c:areaChart><c:grouping val=\"standard\"/><c:varyColors val=\"0\"/>" + sers + dlbls +
                   axes_ids + "</c:areaChart>" + axes;
            break;
        case ChartType::Pie:
            plot = "<c:pieChart><c:varyColors val=\"1\"/>" + sers + dlbls + "<c:firstSliceAng val=\"0\"/></c:pieChart>";
            break;
        case ChartType::Doughnut:
            plot = "<c:doughnutChart><c:varyColors val=\"1\"/>" + sers + dlbls + "<c:firstSliceAng val=\"0\"/><c:holeSize val=\"55\"/></c:doughnutChart>";
            break;
    }
    std::string x = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                    "<c:chartSpace xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" "
                    "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" "
                    "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><c:chart>";
    if (!ch.title.empty()) {
        x += "<c:title><c:tx><c:rich><a:bodyPr/><a:p><a:r><a:t>" + xml_escape(ch.title) +
             "</a:t></a:r></a:p></c:rich></c:tx><c:overlay val=\"0\"/></c:title><c:autoTitleDeleted val=\"0\"/>";
    } else {
        x += "<c:autoTitleDeleted val=\"1\"/>";
    }
    x += "<c:plotArea><c:layout/>" + plot + "</c:plotArea>";
    if (ch.show_legend) {
        const bool right_leg = (ch.type == ChartType::Pie || ch.type == ChartType::Doughnut);
        x += "<c:legend><c:legendPos val=\"" + std::string(right_leg ? "r" : "b") + "\"/><c:overlay val=\"0\"/></c:legend>";
    }
    x += "<c:plotVisOnly val=\"1\"/></c:chart></c:chartSpace>";
    return x;
}

std::string drawing_xml(const Sheet& sh, uint64_t shift) {
    std::string x = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                    "<xdr:wsDr xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\" "
                    "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">";
    for (size_t i = 0; i < sh.charts.size(); ++i) {
        const auto& ch = sh.charts[i];
        const uint64_t fr = ch.anchor.row + shift;
        const uint32_t fc = ch.anchor.col;
        x +=
            "<xdr:oneCellAnchor><xdr:from><xdr:col>" + std::to_string(fc) + "</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>" +
            std::to_string(fr) + "</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:ext cx=\"" +
            std::to_string(uint64_t(ch.width_px) * 9525) + "\" cy=\"" + std::to_string(uint64_t(ch.height_px) * 9525) +
            "\"/>"
            "<xdr:graphicFrame macro=\"\"><xdr:nvGraphicFramePr><xdr:cNvPr id=\"" +
            std::to_string(i + 2) + "\" name=\"Chart " + std::to_string(i + 1) +
            "\"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x=\"0\" y=\"0\"/>"
            "<a:ext cx=\"0\" cy=\"0\"/></xdr:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/chart\">"
            "<c:chart xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" "
            "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" r:id=\"rId" +
            std::to_string(i + 1) + "\"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:oneCellAnchor>";
    }
    return x + "</xdr:wsDr>";
}

std::u32string excel_sheet_prefix(std::u32string_view name, size_t max_units) {
    size_t length = 0;
    size_t units = 0;
    for (char32_t ch : name) {
        units += ch > 0xFFFF ? 2 : 1;
        if (units > max_units) break;
        ++length;
    }
    auto prefix = std::u32string(name.substr(0, length));
    if (!prefix.empty() && prefix.front() == U'\'') prefix.front() = U'_';
    if (!prefix.empty() && prefix.back() == U'\'') prefix.back() = U'_';
    return prefix;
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

    if (!opts.macro_enabled && !wb.vba_project.empty()) {
        rep.ok = false;
        rep.error = "Save as .xlsm or .aegis to preserve the workbook's VBA project";
        return rep;
    }
    StyleBook styles;

    // Assign names once so formulas, charts, filters and pivot sources all use the same names.
    std::map<std::string, std::string> excel_names;
    std::set<std::string> used_names{"history"}; // reserved by Excel
    bool renamed_sheets = false;
    for (const auto& name : names) {
        if (!is_valid_utf8(name)) {
            rep.ok = false;
            rep.error = "Cannot export a worksheet name that is not valid UTF-8";
            return rep;
        }
        auto clean = utf8_to_u32(name);
        for (auto& ch : clean) {
            if (ch < U' ' || ch == 0xFFFE || ch == 0xFFFF ||
                std::u32string_view(U"[]:*?/\\").find(ch) != std::u32string_view::npos) ch = U'_';
        }
        if (clean.empty()) clean = U"Sheet";
        std::string excel_name = u32_to_utf8(excel_sheet_prefix(clean, 31));
        for (size_t suffix_id = 2; !used_names.insert(ascii_lower(excel_name)).second; ++suffix_id) {
            const auto suffix = "_" + std::to_string(suffix_id);
            excel_name = u32_to_utf8(excel_sheet_prefix(clean, 31 - suffix.size())) + suffix;
        }
        if (name != excel_name) {
            renamed_sheets = true;
            rep.warnings.push_back("Sheet '" + name + "' exported as '" + excel_name + "' for Excel compatibility");
        }
        excel_names.emplace(name, std::move(excel_name));
    }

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
    auto export_formula = [&](const std::string& host, std::string text, std::optional<uint64_t> row = std::nullopt) {
        // Excel has no tables for our columns: Sheet[Column] becomes a column reference and
        // [@Column] the cell of the formula's own row
        if (text.find('[') != std::string::npos) text = expand_structured_refs(text, wb.name_scope(host), row);
        for (const auto& hs : header_sheets) text = formula_after_row_insert(text, host, hs, 0, 1);
        if (renamed_sheets) {
            text = rewrite_formula_refs(text, [&](const ParsedRef& ref) {
                ParsedRef mapped = ref;
                if (ref.sheet) {
                    if (const auto* target = wb.get_sheet(*ref.sheet)) mapped.sheet = excel_names.at(target->name);
                }
                return mapped;
            });
        }
        std::string body = text.size() > 1 && text[0] == '=' ? text.substr(1) : text;
        return formula_to_ooxml(body);
    };

    ZipWriter zip;
    std::vector<std::string> sheet_xml(names.size());
    std::vector<std::string> defined_names;
    std::vector<int> drawing_of_sheet(names.size(), -1);
    int drawing_count = 0;
    PivotPackage pivot_package;
    bool has_dynamic = false;
    int chart_count = 0;
    std::vector<std::pair<std::string, std::string>> extra_parts; // path -> content
    std::vector<std::string> drawing_paths, chart_paths;
    constexpr uint64_t kExcelMaxRows = 1'048'576;

    for (size_t si = 0; si < names.size(); ++si) {
        const Sheet* sh = wb.get_sheet(names[si]);
        const auto& excel_name = excel_names.at(sh->name);
        const uint64_t shift = has_header(sh->name) ? 1 : 0;
        // Cells are produced column by column but written row by row. One vector per row (instead of
        // a map node per cell) keeps a 4-million-cell sheet from costing seconds and gigabytes here.
        struct GridRow {
            std::vector<std::pair<uint32_t, std::string>> cells;
            bool sorted = true;
        };
        std::map<uint64_t, GridRow> grid;
        auto put_cell = [&](uint64_t xr, uint32_t c, std::string cell) {
            GridRow& row = grid[xr];
            if (!row.cells.empty() && row.cells.back().first >= c) row.sorted = false;
            row.cells.emplace_back(c, std::move(cell));
        };
        auto normalize = [](GridRow& row) { // column order; a later write to the same cell wins
            if (row.sorted) return;
            std::stable_sort(row.cells.begin(), row.cells.end(), [](const auto& a, const auto& b) { return a.first < b.first; });
            std::vector<std::pair<uint32_t, std::string>> out;
            out.reserve(row.cells.size());
            for (auto& cell : row.cells) {
                if (!out.empty() && out.back().first == cell.first) out.back() = std::move(cell);
                else out.push_back(std::move(cell));
            }
            row.cells = std::move(out);
            row.sorted = true;
        };
        auto has_cell = [&](uint64_t xr, uint32_t c) {
            auto it = grid.find(xr);
            if (it == grid.end()) return false;
            normalize(it->second);
            const auto& cells = it->second.cells;
            auto pos = std::lower_bound(cells.begin(), cells.end(), c, [](const auto& e, uint32_t col) { return e.first < col; });
            return pos != cells.end() && pos->first == c;
        };
        // The xf index of a cell depends only on its style and on whether it holds a date (with or
        // without a time); numbers with a unit get a format of their own and are not cached
        std::unordered_map<uintptr_t, int> xf_cache;
        bool truncated = false;
        bool redacted = false;

        if (shift) {
            for (uint32_t c = 0; c < sh->columns.size(); ++c) {
                std::string ref = CellCoord{0, c}.to_a1();
                put_cell(0, c, "<c r=\"" + ref + "\" t=\"inlineStr\" s=\"" + std::to_string(styles.for_cell(nullptr, CellValue{}, true)) +
                             "\"><is><t xml:space=\"preserve\">" + xml_escape(sh->columns[c].schema.name) + "</t></is></c>");
            }
        }

        auto emit_value = [&](uint64_t r, uint32_t c, const CellValue& v, const std::string& f_xml) -> bool {
            const uint64_t xr = r + shift;
            if (xr >= kExcelMaxRows) { truncated = true; return false; }
            const std::string ref = CellCoord{xr, c}.to_a1();
            const CellStyle* st = sh->styles.get(CellCoord{r, c});
            int s = 0;
            const Unit& vu = v.unit;
            const bool plain_unit = vu.symbol.empty() && vu.is_dimensionless() && vu.currency == CurrencyCode::None;
            if (v.is_numeric() && !plain_unit) {
                s = styles.for_cell(st, v);
            } else {
                const uintptr_t kind = v.is_date() ? (std::get<IsoDate>(v.data).has_time() ? 2 : 1) : 0;
                const uintptr_t key = reinterpret_cast<uintptr_t>(st) * 4 + kind; // style pointers are stable
                auto [it, fresh] = xf_cache.try_emplace(key, 0);
                if (fresh) it->second = styles.for_cell(st, v);
                s = it->second;
            }
            auto open = [&](const char* t) {
                std::string o = "<c r=\"" + ref + "\"";
                if (f_xml.starts_with("<f t=\"array\"")) { o += " cm=\"1\""; has_dynamic = true; }
                if (t) o += std::string(" t=\"") + t + "\"";
                if (s) o += " s=\"" + std::to_string(s) + "\"";
                return o + ">";
            };
            std::string cell;
            if (v.is_numeric()) {
                cell = open(nullptr) + f_xml + "<v>" + format_double_roundtrip(*v.as_double()) + "</v></c>";
            } else if (v.is_date()) {
                cell = open(nullptr) + f_xml + "<v>" + format_double_roundtrip(std::get<IsoDate>(v.data).to_excel_serial()) + "</v></c>";
            } else if (v.is_bool()) {
                cell = open("b") + f_xml + "<v>" + (std::get<bool>(v.data) ? "1" : "0") + "</v></c>";
            } else if (v.is_error()) {
                std::string e(to_string(v.error()));
                if (!parse_error_literal(e) || e == "#UNIT!" || e == "#CYCLE!" || e == "#TYPE!" || e == "#SEC!" || e == "#WASM!") e = "#VALUE!";
                cell = open("e") + f_xml + "<v>" + e + "</v></c>";
            } else if (v.is_string()) {
                const std::string& sv = std::get<std::string>(v.data);
                if (!f_xml.empty()) cell = open("str") + f_xml + "<v>" + xml_escape(sv) + "</v></c>";
                else cell = open("inlineStr") + "<is><t xml:space=\"preserve\">" + xml_escape(sv) + "</t></is></c>";
            } else if (!f_xml.empty()) {
                cell = open(nullptr) + f_xml + "</c>";
            } else if (s) {
                cell = open(nullptr) + "</c>";
                cell = cell.substr(0, cell.size() - 5) + "/>"; // <c r=".." s=".."/>
            } else {
                return false;
            }
            put_cell(xr, c, std::move(cell));
            ++rep.cells;
            return true;
        };

        for (uint32_t c = 0; c < sh->columns.size(); ++c) {
            const Column& col = sh->columns[c];
            const bool enc = col.schema.encrypted;
            const bool reveal = enc && opts.include_decrypted && wb.is_key_unlocked(col.schema.key_id);
            for (uint64_t r : col.occupied_rows()) {
                if (enc && !reveal) {
                    redacted = true;
                    emit_value(r, c, CellValue::from_string("[ENCRYPTED]"), "");
                    continue;
                }
                CellValue v = wb.get_cell_value(sh->name, CellCoord{r, c}, false);
                std::string f_xml;
                if (!enc) {
                    if (auto f = col.get_formula(r)) {
                        // WASM UDFs (=WASM(...) and the =WASM.NAME(...) shorthand) do not exist in Excel,
                        // which recalculates on load: only their cached value is written
                        auto compiled_f = col.get_compiled_formula(r);
                        const bool calls_wasm = compiled_f && std::any_of(compiled_f->code.begin(), compiled_f->code.end(),
                            [](const Instruction& in) { return in.op == Opcode::CallWasm; });
                        if (!calls_wasm && ascii_upper(*f).find("WASM(") == std::string::npos) {
                            std::string attrs;
                            if (auto sp = sh->spills.find(CellCoord{r, c}); sp != sh->spills.end()) {
                                // Cell metadata marks this array as resizable in Excel.
                                if (sp->second.blocked)
                                    attrs = " t=\"array\" ref=\"" + CellCoord{r + shift, c}.to_a1() + "\"";
                                else
                                    attrs = " t=\"array\" ref=\"" + CellCoord{r + shift, c}.to_a1() + ":" +
                                            CellCoord{r + shift + sp->second.rows - 1, c + sp->second.cols - 1}.to_a1() + "\"";
                            }
                            if (attrs.empty()) {
                                auto compiled = col.get_compiled_formula(r);
                                if (compiled && compiled->may_spill) attrs = " t=\"array\" ref=\"" + CellCoord{r + shift, c}.to_a1() + "\"";
                            }
                            f_xml = "<f" + attrs + ">" + xml_escape(export_formula(sh->name, *f, r)) + "</f>";
                        }
                    }
                }
                emit_value(r, c, v, f_xml);
            }
        }
        // Spilled results (cached values for the array formulas above)
        for (const auto& [a, info] : sh->spills) {
            if (info.blocked) continue;
            for (uint32_t r = 0; r < info.rows; ++r) {
                for (uint32_t c = 0; c < info.cols; ++c) {
                    if (r == 0 && c == 0) continue;
                    CellCoord cc{a.row + r, a.col + c};
                    if (cc.col >= sh->columns.size()) continue;
                    emit_value(cc.row, cc.col, sh->columns[cc.col].get_value(cc.row), "");
                }
            }
        }
        // The cached worksheet and the cache definition must describe the same source revision.
        for (const auto& p : sh->pivots) {
            PivotData data;
            if (!wb.pivot_data(p, data, rep.error)) {
                rep.ok = false;
                return rep;
            }
            auto start = p.output.start;
            const auto bottom = start.row + data.groups.size() + 1;
            if (bottom + shift >= kExcelMaxRows || start.col >= 1023) {
                rep.ok = false;
                rep.error = "Pivot result exceeds worksheet limits";
                return rep;
            }
            for (uint32_t c = start.col; c <= start.col + 1; ++c) {
                if (c < sh->columns.size() && sh->columns[c].schema.encrypted) {
                    rep.ok = false;
                    rep.error = "Encrypted pivot output";
                    return rep;
                }
                for (uint64_t r = start.row; r <= std::max(p.output.end.row, bottom); ++r) {
                    if (!p.output.contains({r, c}) && has_cell(r + shift, c)) {
                        rep.ok = false;
                        rep.error = "Move cells below the pivot before exporting";
                        return rep;
                    }
                    if (has_cell(r + shift, c)) { // has_cell left the row sorted
                        auto& cells = grid.at(r + shift).cells;
                        cells.erase(std::lower_bound(cells.begin(), cells.end(), c,
                                                     [](const auto& e, uint32_t col) { return e.first < col; }));
                        --rep.cells;
                    }
                }
            }
            auto title = wb.get_cell_value(sh->name, start);
            emit_value(start.row, start.col, title.is_empty() ? CellValue::from_string("행 레이블") : title, "");
            emit_value(start.row, start.col + 1, CellValue::from_string(p.caption), "");
            auto r = start.row + 1;
            for (const auto& group : data.groups) {
                emit_value(r, start.col, group.label.is_empty() ? CellValue::from_string("(빈 값)") : group.label, "");
                emit_value(r++, start.col + 1, group.result(p.op), "");
            }
            emit_value(r, start.col, CellValue::from_string("총합계"), "");
            emit_value(r, start.col + 1, data.grand.result(p.op), "");
        }
        // Formatting on otherwise empty cells
        for (const auto& [cc, st] : sh->styles) {
            const uint64_t xr = cc.row + shift;
            if (xr < kExcelMaxRows && !has_cell(xr, cc.col)) emit_value(cc.row, cc.col, CellValue{}, "");
        }
        if (truncated) rep.warnings.push_back("Sheet '" + sh->name + "' exceeds Excel's 1,048,576-row limit; extra rows were not exported");
        if (redacted) rep.warnings.push_back("Encrypted columns in '" + sh->name + "' were exported as [ENCRYPTED]");

        // Rows hidden by the AutoFilter or by the user
        std::set<uint64_t> hidden;
        if (sh->filter.active && !sh->filter.criteria.empty()) {
            for (uint64_t r = sh->filter.header_row + 1; r < sh->max_row && r + shift < kExcelMaxRows; ++r) {
                if (wb.row_hidden(*sh, r)) hidden.insert(r + shift);
            }
        }
        for (uint64_t r : sh->hidden_rows)
            if (r + shift < kExcelMaxRows) hidden.insert(r + shift);

        std::string x;
        x.reserve(1024 + grid.size() * 64);
        x += "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
        x += "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" "
             "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">";
        if (!sh->code_name.empty()) x += "<sheetPr codeName=\"" + xml_escape(sh->code_name,true) + "\"/>";
        if (shift || sh->frozen_cols || sh->frozen_rows) {
            auto rows = sh->frozen_rows + shift;
            auto cols = sh->frozen_cols;
            x += "<sheetViews><sheetView workbookViewId=\"0\"><pane";
            if (cols) x += " xSplit=\"" + std::to_string(cols) + "\"";
            if (rows) x += " ySplit=\"" + std::to_string(rows) + "\"";
            x += " topLeftCell=\"" + CellCoord{rows,cols}.to_a1() + "\" activePane=\"" +
                 (rows && cols ? "bottomRight" : rows ? "bottomLeft" : "topRight") + "\" state=\"frozen\"/></sheetView></sheetViews>";
        }
        x += "<sheetFormatPr defaultRowHeight=\"15\"/>";
        if (!sh->columns.empty()) {
            x += "<cols>";
            for (uint32_t c = 0; c < sh->columns.size(); ++c) {
                double w = std::max(1.0, (static_cast<double>(sh->columns[c].schema.width_px) - 5.0) / 7.0);
                char buf[96];
                std::snprintf(buf, sizeof(buf), "<col min=\"%u\" max=\"%u\" width=\"%.2f\" customWidth=\"1\"%s/>", c + 1, c + 1, w,
                              sh->hidden_cols.count(c) ? " hidden=\"1\"" : "");
                x += buf;
            }
            x += "</cols>";
        }
        x += "<sheetData>";
        std::set<uint64_t> row_ids;
        for (const auto& [r, _] : grid) row_ids.insert(r);
        row_ids.insert(hidden.begin(), hidden.end());
        std::map<uint64_t, uint32_t> heights; // exported row index -> px
        for (const auto& [r, h] : sh->row_heights) {
            if (r + shift >= kExcelMaxRows) break;
            heights[r + shift] = h;
            row_ids.insert(r + shift);
        }
        for (uint64_t r : row_ids) {
            x += "<row r=\"" + std::to_string(r + 1) + "\"" + (hidden.count(r) ? " hidden=\"1\"" : "");
            if (auto ht = heights.find(r); ht != heights.end()) {
                char buf[64];
                std::snprintf(buf, sizeof(buf), " ht=\"%.2f\" customHeight=\"1\"", ht->second * 0.75); // px -> pt
                x += buf;
            }
            x += ">";
            if (auto it = grid.find(r); it != grid.end()) {
                normalize(it->second);
                for (auto& [c, cell] : it->second.cells) x += cell;
            }
            x += "</row>";
        }
        x += "</sheetData>";

        if (sh->filter.active) {
            const uint64_t hr = sh->filter.header_row + shift;
            const uint64_t lr = std::max<uint64_t>(hr, (sh->max_row > 0 ? sh->max_row - 1 : 0) + shift);
            const std::string ref = CellCoord{hr, sh->filter.c0}.to_a1() + ":" + CellCoord{lr, sh->filter.c1}.to_a1();
            x += "<autoFilter ref=\"" + ref + "\">";
            for (const auto& [c, crit] : sh->filter.criteria) {
                if (auto it = sh->filter.values.find(c); it != sh->filter.values.end()) {
                    x += "<filterColumn colId=\"" + std::to_string(c-sh->filter.c0) + "\"><filters";
                    x += it->second.contains("") ? " blank=\"1\">" : ">";
                    for (const auto& val : it->second)
                        if (!val.empty()) x += "<filter val=\"" + xml_escape(val,true) + "\"/>";
                    x += "</filters></filterColumn>";
                } else x += filter_column_xml(c-sh->filter.c0,crit,sh->filter.second.contains(c) ? &sh->filter.second.at(c) : nullptr);
            }
            x += "</autoFilter>";
            defined_names.push_back("<definedName name=\"_xlnm._FilterDatabase\" localSheetId=\"" + std::to_string(si) +
                                    "\" hidden=\"1\">" + xml_escape(sheet_ref(excel_name, {hr, sh->filter.c0}, {lr, sh->filter.c1})) +
                                    "</definedName>");
        }
        if (shift) {
            const uint32_t last_col = sh->columns.empty() ? 0 : static_cast<uint32_t>(sh->columns.size() - 1);
            defined_names.push_back(std::string("<definedName name=\"") + kSchemaHeaderName + "\" localSheetId=\"" +
                                    std::to_string(si) + "\" hidden=\"1\">" +
                                    xml_escape(sheet_ref(excel_name, {0, 0}, {0, last_col})) + "</definedName>");
        }
        if (!sh->merges.empty()) {
            x += "<mergeCells count=\"" + std::to_string(sh->merges.size()) + "\">";
            for (auto m : sh->merges) {
                m.start.row += shift;
                m.end.row += shift;
                x += "<mergeCell ref=\"" + m.start.to_a1() + ":" + m.end.to_a1() + "\"/>";
            }
            x += "</mergeCells>";
        }
        int priority = 1;
        for (const auto& rule : sh->cond_rules) {
            CellCoord a{rule.start.row + shift, rule.start.col};
            CellCoord b{rule.end.row + shift, rule.end.col};
            const std::string sqref = (a == b) ? a.to_a1() : a.to_a1() + ":" + b.to_a1();
            x += "<conditionalFormatting sqref=\"" + sqref + "\">";
            if (rule.kind == CondKind::Highlight)
                x += cf_rules_xml(rule.criterion, styles.dxf(rule.style), priority, a);
            else if (rule.kind == CondKind::Formula) {
                x += "<cfRule type=\"expression\" priority=\"" + std::to_string(priority++) + "\" dxfId=\"" +
                     std::to_string(styles.dxf(rule.style)) + "\"><formula>" + xml_escape(export_formula(sh->name, rule.criterion)) +
                     "</formula></cfRule>";
            } else {
                const std::string tag = rule.kind == CondKind::DataBar ? "dataBar" : "colorScale";
                auto color = [](uint32_t rgb) {
                    char hex[16];
                    std::snprintf(hex, sizeof(hex), "FF%06X", rgb & 0xffffff);
                    return "<color rgb=\"" + std::string(hex) + "\"/>";
                };
                x += "<cfRule type=\"" + tag + "\" priority=\"" + std::to_string(priority++) + "\"><" + tag + "><cfvo type=\"min\"/>";
                if (rule.midpoint_color) x += "<cfvo type=\"percentile\" val=\"50\"/>";
                x += "<cfvo type=\"max\"/>";
                if (rule.kind == CondKind::ColorScale) x += color(rule.low_color);
                if (rule.midpoint_color) x += color(*rule.midpoint_color);
                x += color(rule.style.fill_color.value_or(0x638EC6)) + "</" + tag + "></cfRule>";
            }
            x += "</conditionalFormatting>";
        }
        if (!sh->validations.empty()) {
            x += "<dataValidations count=\"" + std::to_string(sh->validations.size()) + "\">";
            for (const auto& v : sh->validations) {
                CellCoord a{v.range.start.row + shift, v.range.start.col};
                CellCoord b{std::min<uint64_t>(v.range.end.row + shift, kExcelMaxRows - 1), v.range.end.col};
                const std::string sqref = (a == b) ? a.to_a1() : a.to_a1() + ":" + b.to_a1();
                if (v.kind == ValidationKind::List) {
                    std::string list;
                    for (const auto& item : v.items) list += (list.empty() ? "" : ",") + item;
                    x += "<dataValidation type=\"list\" allowBlank=\"1\" showInputMessage=\"1\" showErrorMessage=\"1\" sqref=\"" +
                         sqref + "\"><formula1>" + xml_escape("\"" + list + "\"") + "</formula1></dataValidation>";
                } else {
                    x += std::string("<dataValidation type=\"") + (v.kind == ValidationKind::Whole ? "whole" : "decimal") +
                         "\" operator=\"between\" allowBlank=\"1\" showErrorMessage=\"1\" sqref=\"" + sqref + "\"><formula1>" +
                         format_double_roundtrip(v.min) + "</formula1><formula2>" + format_double_roundtrip(v.max) +
                         "</formula2></dataValidation>";
                }
            }
            x += "</dataValidations>";
        }
        std::string sheet_rels;
        if (!sh->links.empty()) {
            x += "<hyperlinks>";
            int k = 0;
            for (const auto& [cc, url] : sh->links) {
                if (cc.row + shift >= kExcelMaxRows) continue;
                const std::string id = "rIdLink" + std::to_string(++k);
                x += "<hyperlink ref=\"" + CellCoord{cc.row + shift, cc.col}.to_a1() + "\" r:id=\"" + id + "\"/>";
                sheet_rels += "<Relationship Id=\"" + id +
                              "\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"" +
                              xml_escape(url, true) + "\" TargetMode=\"External\"/>";
            }
            x += "</hyperlinks>";
        }
        for (const auto& p : sh->pivots) {
            if (const auto* source = wb.get_sheet(p.source_sheet)) {
                sheet_rels += pivot_package.add(zip, *source, excel_names.at(source->name), p, has_header(source->name), shift);
            }
        }
        if (!sh->charts.empty()) {
            const int d = ++drawing_count;
            drawing_of_sheet[si] = d;
            x += "<drawing r:id=\"rId1\"/>";
            const std::string dpath = "xl/drawings/drawing" + std::to_string(d) + ".xml";
            extra_parts.emplace_back(dpath, drawing_xml(*sh, shift));
            drawing_paths.push_back("/" + dpath);
            std::string drels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                                "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">";
            for (size_t k = 0; k < sh->charts.size(); ++k) {
                const int cn = ++chart_count;
                const std::string cpath = "xl/charts/chart" + std::to_string(cn) + ".xml";
                const auto& chart = sh->charts[k];
                extra_parts.emplace_back(cpath, chart_xml(wb.chart_data(sh->name, chart), excel_name, chart, shift));
                chart_paths.push_back("/" + cpath);
                drels += "<Relationship Id=\"rId" + std::to_string(k + 1) +
                         "\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart\" Target=\"../charts/chart" +
                         std::to_string(cn) + ".xml\"/>";
            }
            extra_parts.emplace_back("xl/drawings/_rels/drawing" + std::to_string(d) + ".xml.rels", drels + "</Relationships>");
            extra_parts.emplace_back(
                "xl/worksheets/_rels/sheet" + std::to_string(si + 1) + ".xml.rels",
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">"
                "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing\" "
                "Target=\"../drawings/drawing" +
                    std::to_string(d) + ".xml\"/>" + sheet_rels + "</Relationships>");
        } else if (!sheet_rels.empty())
            extra_parts.emplace_back("xl/worksheets/_rels/sheet" + std::to_string(si + 1) + ".xml.rels", rel_document(sheet_rels));
        x += "</worksheet>";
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
    for (const auto& p : drawing_paths) ct += "<Override PartName=\"" + p + "\" ContentType=\"application/vnd.openxmlformats-officedocument.drawing+xml\"/>";
    for (const auto& p : chart_paths) ct += "<Override PartName=\"" + p + "\" ContentType=\"application/vnd.openxmlformats-officedocument.drawingml.chart+xml\"/>";
    if (opts.macro_enabled) {
        const std::string standard = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml";
        ct.replace(ct.find(standard), standard.size(), "application/vnd.ms-excel.sheet.macroEnabled.main+xml");
        if (!wb.vba_project.empty()) {
            ct += R"(<Override PartName="/xl/vbaProject.bin" ContentType="application/vnd.ms-office.vbaProject"/>)";
            zip.add("xl/vbaProject.bin", std::string_view(reinterpret_cast<const char*>(wb.vba_project.data()), wb.vba_project.size()));
        }
    }
    if (has_dynamic) {
        ct +=
            R"(<Override PartName="/xl/metadata.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheetMetadata+xml"/>)";
        zip.add(
            "xl/metadata.xml",
            R"(<metadata xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:xda="http://schemas.microsoft.com/office/spreadsheetml/2017/dynamicarray"><metadataTypes count="1"><metadataType name="XLDAPR" minSupportedVersion="120000" copy="1" pasteAll="1" pasteValues="1" merge="1" splitFirst="1" rowColShift="1" clearFormats="1" clearComments="1" assign="1" coerce="1" cellMeta="1"/></metadataTypes><futureMetadata name="XLDAPR" count="1"><bk><extLst><ext uri="{bdbb8cdc-fa1e-496e-a857-3c3f30c029c3}"><xda:dynamicArrayProperties fDynamic="1" fCollapsed="0"/></ext></extLst></bk></futureMetadata><cellMetadata count="1"><bk><rc t="1" v="0"/></bk></cellMetadata></metadata>)");
    }
    ct += pivot_package.types + "</Types>";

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
    if (!wb.code_name.empty()) wbx.insert(wbx.find("<sheets>"),"<workbookPr codeName=\"" + xml_escape(wb.code_name,true) + "\"/>");
    std::string wbrels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"
                         "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">";
    for (size_t i = 0; i < names.size(); ++i) {
        const auto& excel_name = excel_names.at(names[i]);
        wbx += "<sheet name=\"" + xml_escape(excel_name, true) + "\" sheetId=\"" + std::to_string(i + 1) +
               "\" r:id=\"rId" + std::to_string(i + 1) + "\"/>";
        wbrels += "<Relationship Id=\"rId" + std::to_string(i + 1) +
                  "\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet" +
                  std::to_string(i + 1) + ".xml\"/>";
    }
    wbx += "</sheets>";
    for (const auto& d : wb.defined_names()) {
        const std::string body = export_formula(std::string(), d.formula);
        defined_names.push_back("<definedName name=\"" + xml_escape(d.name, true) + "\"" +
                                (d.comment.empty() ? std::string() : " comment=\"" + xml_escape(d.comment, true) + "\"") + ">" +
                                xml_escape(body) + "</definedName>");
    }
    if (!defined_names.empty()) {
        wbx += "<definedNames>";
        for (const auto& d : defined_names) wbx += d;
        wbx += "</definedNames>";
    }
    wbx += "<calcPr calcId=\"191029\" fullCalcOnLoad=\"1\"/>";
    if (!pivot_package.caches.empty()) wbx += "<pivotCaches>" + pivot_package.caches + "</pivotCaches>";
    wbx += "</workbook>";
    if (!is_valid_utf8(wbx)) {
        rep.ok = false;
        rep.error = "Cannot export xl/workbook.xml: invalid UTF-8";
        return rep;
    }
    wbrels += pivot_package.workbook_rels;
    if (!wb.vba_project.empty())
        wbrels +=
            R"(<Relationship Id="vbaProject" Type="http://schemas.microsoft.com/office/2006/relationships/vbaProject" Target="vbaProject.bin"/>)";
    if (has_dynamic)
        wbrels +=
            R"(<Relationship Id="dynamicMetadata" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sheetMetadata" Target="metadata.xml"/>)";
    wbrels += "<Relationship Id=\"rId" + std::to_string(names.size() + 1) +
              "\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>";

    zip.add("[Content_Types].xml", ct);
    zip.add("_rels/.rels", root_rels);
    zip.add("docProps/app.xml", app_xml);
    zip.add("xl/workbook.xml", wbx);
    zip.add("xl/_rels/workbook.xml.rels", wbrels);
    zip.add("xl/styles.xml", styles.xml());
    for (size_t i = 0; i < names.size(); ++i) {
        zip.add("xl/worksheets/sheet" + std::to_string(i + 1) + ".xml", sheet_xml[i]);
        if (zip.size() > 0xF0000000ULL) {
            rep.ok = false;
            rep.error = "Export exceeds 4 GB ZIP limit";
            return rep;
        }
    }
    for (const auto& [path, content] : extra_parts) zip.add(path, content);
    out = zip.finish();
    return rep;
}

std::vector<uint8_t> deflate_raw(std::span<const uint8_t> in) {
    return deflate_impl(in);
}

XlsxExportReport export_xlsx_file(const Workbook& wb, const std::string& utf8_path, const XlsxExportOptions& opts) {
    std::vector<uint8_t> bytes;
    XlsxExportOptions file_options = opts;
    file_options.macro_enabled = ascii_lower(utf8_path).ends_with(".xlsm");
    XlsxExportReport rep = export_xlsx(wb, bytes, file_options);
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
