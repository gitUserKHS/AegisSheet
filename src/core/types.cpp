#include "core/types.hpp"

#include <algorithm>
#include <array>
#include <cctype>
#include <charconv>
#include <cmath>
#include <cstdio>
#include <iterator>
#include <stdexcept>

namespace aegis {

// ============================================================================
// 128-bit & 256-bit Unsigned Arithmetic Helpers for Decimal128
// ============================================================================
namespace {

struct U128 {
    uint64_t lo = 0;
    uint64_t hi = 0;

    [[nodiscard]] constexpr int cmp(const U128& r) const noexcept {
        if (hi != r.hi) return hi < r.hi ? -1 : 1;
        if (lo != r.lo) return lo < r.lo ? -1 : 1;
        return 0;
    }
    [[nodiscard]] constexpr bool is_zero() const noexcept { return lo == 0 && hi == 0; }
};

constexpr U128 add128(U128 a, U128 b, bool& overflow) noexcept {
    uint64_t lo = a.lo + b.lo;
    uint64_t carry = (lo < a.lo) ? 1ULL : 0ULL;
    uint64_t hi = a.hi + b.hi + carry;
    overflow = (hi < a.hi) || (carry && hi == a.hi);
    return {lo, hi};
}

constexpr U128 sub128(U128 a, U128 b) noexcept {
    uint64_t borrow = (a.lo < b.lo) ? 1ULL : 0ULL;
    uint64_t lo = a.lo - b.lo;
    uint64_t hi = a.hi - b.hi - borrow;
    return {lo, hi};
}

void mul64_128(uint64_t a, uint64_t b, uint64_t& out_lo, uint64_t& out_hi) noexcept {
    uint64_t a_lo = a & 0xFFFFFFFFULL;
    uint64_t a_hi = a >> 32;
    uint64_t b_lo = b & 0xFFFFFFFFULL;
    uint64_t b_hi = b >> 32;

    uint64_t p0 = a_lo * b_lo;
    uint64_t p1 = a_lo * b_hi;
    uint64_t p2 = a_hi * b_lo;
    uint64_t p3 = a_hi * b_hi;

    uint64_t mid = (p0 >> 32) + (p1 & 0xFFFFFFFFULL) + (p2 & 0xFFFFFFFFULL);
    out_lo = (p0 & 0xFFFFFFFFULL) | (mid << 32);
    out_hi = p3 + (p1 >> 32) + (p2 >> 32) + (mid >> 32);
}

using U256 = std::array<uint64_t, 4>; // little-endian limbs: [0]=lowest, [3]=highest

U256 mul128_256(U128 a, U128 b) noexcept {
    U256 res{};
    auto add_limb = [&](size_t idx, uint64_t val) {
        uint64_t carry = val;
        for (size_t i = idx; i < 4 && carry != 0; ++i) {
            uint64_t sum = res[i] + carry;
            carry = (sum < res[i]) ? 1ULL : 0ULL;
            res[i] = sum;
        }
    };

    uint64_t lo = 0, hi = 0;
    mul64_128(a.lo, b.lo, lo, hi);
    add_limb(0, lo);
    add_limb(1, hi);

    mul64_128(a.lo, b.hi, lo, hi);
    add_limb(1, lo);
    add_limb(2, hi);

    mul64_128(a.hi, b.lo, lo, hi);
    add_limb(1, lo);
    add_limb(2, hi);

    mul64_128(a.hi, b.hi, lo, hi);
    add_limb(2, lo);
    add_limb(3, hi);
    return res;
}

int cmp256(const U256& a, const U256& b) noexcept {
    for (int i = 3; i >= 0; --i) {
        if (a[i] != b[i]) return a[i] < b[i] ? -1 : 1;
    }
    return 0;
}

U256 sub256(const U256& a, const U256& b) noexcept {
    U256 r{};
    uint64_t borrow = 0;
    for (size_t i = 0; i < 4; ++i) {
        uint64_t sub = b[i] + borrow;
        uint64_t next_borrow = (sub < b[i]) || (a[i] < sub) ? 1ULL : 0ULL;
        r[i] = a[i] - sub;
        borrow = next_borrow;
    }
    return r;
}

void shl1_256(U256& a) noexcept {
    uint64_t carry = 0;
    for (size_t i = 0; i < 4; ++i) {
        uint64_t next = a[i] >> 63;
        a[i] = (a[i] << 1) | carry;
        carry = next;
    }
}

void divmod256_by_u128(const U256& num, U128 denom, U256& quot, U128& rem) noexcept {
    quot = {};
    U256 r{};
    U256 d{denom.lo, denom.hi, 0, 0};
    for (int bit = 255; bit >= 0; --bit) {
        shl1_256(r);
        uint64_t nbit = (num[bit / 64] >> (bit % 64)) & 1ULL;
        r[0] |= nbit;
        if (cmp256(r, d) >= 0) {
            r = sub256(r, d);
            quot[bit / 64] |= (1ULL << (bit % 64));
        }
    }
    rem = {r[0], r[1]};
}

std::pair<U128, uint64_t> divmod128_by_u64(U128 a, uint64_t d) noexcept {
    uint64_t q_hi = a.hi / d;
    uint64_t r_hi = a.hi % d;

    // Divide (r_hi << 64 | a.lo) by d bit by bit (portable, exact, no __uint128 needed on MSVC)
    uint64_t q_lo = 0;
    uint64_t rem = r_hi;
    for (int bit = 63; bit >= 0; --bit) {
        uint64_t carry_out = rem >> 63;
        rem = (rem << 1) | ((a.lo >> bit) & 1ULL);
        if (carry_out != 0 || rem >= d) {
            rem -= d;
            q_lo |= (1ULL << bit);
        }
    }
    return {{q_lo, q_hi}, rem};
}

} // namespace

// ============================================================================
// String Helpers
// ============================================================================
std::string_view trim_sv(std::string_view s) noexcept {
    while (!s.empty() && (s.front() == ' ' || s.front() == '\t' || s.front() == '\r' || s.front() == '\n')) {
        s.remove_prefix(1);
    }
    while (!s.empty() && (s.back() == ' ' || s.back() == '\t' || s.back() == '\r' || s.back() == '\n')) {
        s.remove_suffix(1);
    }
    return s;
}

std::string ascii_upper(std::string_view s) {
    std::string out(s);
    for (char& ch : out) {
        ch = static_cast<char>(std::toupper(static_cast<unsigned char>(ch)));
    }
    return out;
}

std::string ascii_lower(std::string_view s) {
    std::string out(s);
    for (char& ch : out) {
        ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
    }
    return out;
}

// ============================================================================
// Decimal128 Implementation
// ============================================================================
Decimal128 Decimal128::from_int64(int64_t v) {
    bool is_neg = v < 0;
    uint64_t mag = is_neg ? (0ULL - static_cast<uint64_t>(v)) : static_cast<uint64_t>(v);
    uint64_t lo = 0, hi = 0;
    mul64_128(mag, SCALE, lo, hi);
    return Decimal128{lo, hi, is_neg};
}

std::optional<Decimal128> Decimal128::from_double(double v) {
    if (!std::isfinite(v)) return std::nullopt;
    if (std::abs(v) > 1e27) return std::nullopt;
    // to_chars is locale-independent: snprintf would write "1,5" under a comma-decimal C locale
    char buf[128]{};
    auto [ptr, ec] = std::to_chars(buf, buf + sizeof(buf), v, std::chars_format::fixed, 9);
    if (ec != std::errc{}) return std::nullopt;
    return parse(std::string_view(buf, static_cast<size_t>(ptr - buf)));
}

std::optional<Decimal128> exact_decimal_factor(double factor) noexcept {
    auto f = Decimal128::from_double(factor);
    if (!f || f->is_zero()) return std::nullopt;
    const double back = f->to_double();
    if (std::abs(back - factor) > std::abs(factor) * 1e-12) return std::nullopt;
    return f;
}

std::optional<Decimal128> Decimal128::checked_add(const Decimal128& rhs) const noexcept {
    try {
        return *this + rhs;
    } catch (...) {
        return std::nullopt;
    }
}

std::optional<Decimal128> Decimal128::parse(std::string_view raw) {
    auto s = trim_sv(raw);
    if (s.empty()) return std::nullopt;

    bool is_neg = false;
    if (s.front() == '-') {
        is_neg = true;
        s.remove_prefix(1);
    } else if (s.front() == '+') {
        s.remove_prefix(1);
    }
    if (s.empty()) return std::nullopt;

    size_t dot = s.find('.');
    std::string_view int_part = (dot == std::string_view::npos) ? s : s.substr(0, dot);
    std::string_view frac_part = (dot == std::string_view::npos) ? std::string_view{} : s.substr(dot + 1);

    if (int_part.empty() && frac_part.empty()) return std::nullopt;
    for (char c : int_part) {
        if (c < '0' || c > '9') return std::nullopt;
    }
    for (char c : frac_part) {
        if (c < '0' || c > '9') return std::nullopt;
    }

    U128 mag{0, 0};
    for (char c : int_part) {
        U256 prod = mul128_256(mag, U128{10, 0});
        if (prod[2] != 0 || prod[3] != 0) return std::nullopt;
        bool ov = false;
        mag = add128(U128{prod[0], prod[1]}, U128{static_cast<uint64_t>(c - '0'), 0}, ov);
        if (ov) return std::nullopt;
    }

    // Multiply integer magnitude by SCALE (10^9)
    U256 scaled = mul128_256(mag, U128{SCALE, 0});
    if (scaled[2] != 0 || scaled[3] != 0) return std::nullopt;
    mag = {scaled[0], scaled[1]};

    // Parse up to 9 fractional digits and round half-up on 10th digit
    uint64_t frac_val = 0;
    size_t n_frac = std::min<size_t>(frac_part.size(), 9);
    for (size_t i = 0; i < n_frac; ++i) {
        frac_val = frac_val * 10ULL + static_cast<uint64_t>(frac_part[i] - '0');
    }
    for (size_t i = n_frac; i < 9; ++i) {
        frac_val *= 10ULL;
    }
    if (frac_part.size() > 9 && frac_part[9] >= '5') {
        ++frac_val;
    }

    bool ov = false;
    mag = add128(mag, U128{frac_val, 0}, ov);
    if (ov) return std::nullopt;

    return Decimal128{mag.lo, mag.hi, is_neg};
}

Decimal128 Decimal128::from_string(std::string_view s) {
    auto opt = parse(s);
    if (!opt) {
        throw std::invalid_argument("Invalid Decimal128 string");
    }
    return *opt;
}

std::string Decimal128::to_string() const {
    if (is_zero()) return "0";

    U128 cur{lo, hi};
    std::string digits;
    digits.reserve(40);
    while (!cur.is_zero()) {
        auto [q, r] = divmod128_by_u64(cur, 10);
        digits.push_back(static_cast<char>('0' + r));
        cur = q;
    }
    while (digits.size() <= 9) {
        digits.push_back('0');
    }
    std::reverse(digits.begin(), digits.end());

    size_t split = digits.size() - 9;
    std::string int_str = digits.substr(0, split);
    std::string frac_str = digits.substr(split);

    while (!frac_str.empty() && frac_str.back() == '0') {
        frac_str.pop_back();
    }

    std::string out;
    if (neg) out.push_back('-');
    out += int_str;
    if (!frac_str.empty()) {
        out.push_back('.');
        out += frac_str;
    }
    return out;
}

double Decimal128::to_double() const {
    constexpr double two64 = 18446744073709551616.0;
    double val = (static_cast<double>(hi) * two64 + static_cast<double>(lo)) / static_cast<double>(SCALE);
    return neg ? -val : val;
}

std::strong_ordering Decimal128::operator<=>(const Decimal128& rhs) const noexcept {
    if (is_zero() && rhs.is_zero()) return std::strong_ordering::equal;
    if (neg != rhs.neg) {
        return neg ? std::strong_ordering::less : std::strong_ordering::greater;
    }
    int c = U128{lo, hi}.cmp(U128{rhs.lo, rhs.hi});
    if (c == 0) return std::strong_ordering::equal;
    if (!neg) {
        return c < 0 ? std::strong_ordering::less : std::strong_ordering::greater;
    } else {
        return c < 0 ? std::strong_ordering::greater : std::strong_ordering::less;
    }
}

Decimal128 Decimal128::operator+(const Decimal128& rhs) const {
    U128 a{lo, hi};
    U128 b{rhs.lo, rhs.hi};
    if (neg == rhs.neg) {
        bool ov = false;
        U128 sum = add128(a, b, ov);
        if (ov) throw std::overflow_error("Decimal128 addition overflow");
        return Decimal128{sum.lo, sum.hi, neg};
    }
    int c = a.cmp(b);
    if (c == 0) return Decimal128{};
    if (c > 0) {
        U128 diff = sub128(a, b);
        return Decimal128{diff.lo, diff.hi, neg};
    }
    U128 diff = sub128(b, a);
    return Decimal128{diff.lo, diff.hi, rhs.neg};
}

Decimal128 Decimal128::operator-(const Decimal128& rhs) const {
    return *this + (-rhs);
}

Decimal128 Decimal128::operator*(const Decimal128& rhs) const {
    if (is_zero() || rhs.is_zero()) return Decimal128{};
    U256 prod = mul128_256(U128{lo, hi}, U128{rhs.lo, rhs.hi});

    // Half-up rounding: add SCALE / 2
    uint64_t carry = SCALE / 2;
    for (size_t i = 0; i < 4 && carry != 0; ++i) {
        uint64_t sum = prod[i] + carry;
        carry = (sum < prod[i]) ? 1ULL : 0ULL;
        prod[i] = sum;
    }

    U256 q{};
    U128 rem{};
    divmod256_by_u128(prod, U128{SCALE, 0}, q, rem);
    if (q[2] != 0 || q[3] != 0) {
        throw std::overflow_error("Decimal128 multiplication overflow");
    }
    return Decimal128{q[0], q[1], neg != rhs.neg};
}

std::optional<Decimal128> Decimal128::checked_div(const Decimal128& rhs) const {
    if (rhs.is_zero()) return std::nullopt;
    if (is_zero()) return Decimal128{};

    U256 num = mul128_256(U128{lo, hi}, U128{SCALE, 0});
    U128 denom{rhs.lo, rhs.hi};
    U256 q{};
    U128 rem{};
    divmod256_by_u128(num, denom, q, rem);

    // Half-up rounding: if 2 * rem >= denom, round quotient up by 1
    bool twice_ov = false;
    U128 twice_rem = add128(rem, rem, twice_ov);
    if (twice_ov || twice_rem.cmp(denom) >= 0) {
        uint64_t c = 1;
        for (size_t i = 0; i < 4 && c != 0; ++i) {
            uint64_t s = q[i] + c;
            c = (s < q[i]) ? 1ULL : 0ULL;
            q[i] = s;
        }
    }

    if (q[2] != 0 || q[3] != 0) {
        return std::nullopt;
    }
    return Decimal128{q[0], q[1], neg != rhs.neg};
}

Decimal128 Decimal128::operator/(const Decimal128& rhs) const {
    auto res = checked_div(rhs);
    if (!res) throw std::domain_error("Decimal128 division error");
    return *res;
}

// ============================================================================
// StrongType & ErrorCode & CurrencyCode
// ============================================================================
std::string_view to_string(StrongType t) noexcept {
    switch (t) {
        case StrongType::Any: return "Any";
        case StrongType::Int64: return "Int64";
        case StrongType::Double: return "Double";
        case StrongType::Decimal128: return "Decimal128";
        case StrongType::String: return "String";
        case StrongType::IsoDate: return "ISO-Date";
        case StrongType::Bool: return "Bool";
    }
    return "Any";
}

std::optional<StrongType> parse_strong_type(std::string_view s) noexcept {
    auto u = ascii_upper(trim_sv(s));
    if (u == "ANY") return StrongType::Any;
    if (u == "INT64" || u == "INT" || u == "INTEGER") return StrongType::Int64;
    if (u == "DOUBLE" || u == "FLOAT" || u == "FLOAT64") return StrongType::Double;
    if (u == "DECIMAL128" || u == "DECIMAL") return StrongType::Decimal128;
    if (u == "STRING" || u == "TEXT" || u == "STR") return StrongType::String;
    if (u == "ISO-DATE" || u == "ISODATE" || u == "DATE") return StrongType::IsoDate;
    if (u == "BOOL" || u == "BOOLEAN") return StrongType::Bool;
    return std::nullopt;
}

std::string_view to_string(ErrorCode e) noexcept {
    switch (e) {
        case ErrorCode::None: return "";
        case ErrorCode::Ref: return "#REF!";
        case ErrorCode::DivZero: return "#DIV/0!";
        case ErrorCode::UnitMismatch: return "#UNIT!";
        case ErrorCode::Cycle: return "#CYCLE!";
        case ErrorCode::TypeError: return "#TYPE!";
        case ErrorCode::ValueError: return "#VALUE!";
        case ErrorCode::NameError: return "#NAME?"; // Excel spelling (#NAME! is still read)
        case ErrorCode::WasmTrap: return "#WASM!";
        case ErrorCode::WasmLimit: return "#WASM_LIMIT!";
        case ErrorCode::SecurityBlocked: return "#SEC!";
        case ErrorCode::NA: return "#N/A";
        case ErrorCode::Num: return "#NUM!";
        case ErrorCode::Spill: return "#SPILL!";
    }
    return "#VALUE!";
}

std::optional<ErrorCode> parse_error_literal(std::string_view s) noexcept {
    std::string u = ascii_upper(trim_sv(s));
    if (u == "#REF!") return ErrorCode::Ref;
    if (u == "#DIV/0!") return ErrorCode::DivZero;
    if (u == "#UNIT!") return ErrorCode::UnitMismatch;
    if (u == "#CYCLE!") return ErrorCode::Cycle;
    if (u == "#TYPE!") return ErrorCode::TypeError;
    if (u == "#VALUE!") return ErrorCode::ValueError;
    if (u == "#NAME!" || u == "#NAME?") return ErrorCode::NameError;
    if (u == "#WASM!") return ErrorCode::WasmTrap;
    if (u == "#WASM_LIMIT!") return ErrorCode::WasmLimit;
    if (u == "#SEC!") return ErrorCode::SecurityBlocked;
    if (u == "#N/A") return ErrorCode::NA;
    if (u == "#NUM!") return ErrorCode::Num;
    if (u == "#SPILL!") return ErrorCode::Spill;
    if (u == "#NULL!") return ErrorCode::Ref;
    return std::nullopt;
}

namespace {

// Active ISO 4217 alphabetic codes (sorted) with their minor units.
// XXX ("no currency") is deliberately absent.
struct IsoCurrency {
    char code[4];
    int8_t minor;
};
constexpr IsoCurrency kIso4217[] = {
    {"AED", 2}, {"AFN", 2}, {"ALL", 2}, {"AMD", 2}, {"ANG", 2}, {"AOA", 2}, {"ARS", 2}, {"AUD", 2},
    {"AWG", 2}, {"AZN", 2}, {"BAM", 2}, {"BBD", 2}, {"BDT", 2}, {"BGN", 2}, {"BHD", 3}, {"BIF", 0},
    {"BMD", 2}, {"BND", 2}, {"BOB", 2}, {"BOV", 2}, {"BRL", 2}, {"BSD", 2}, {"BTN", 2}, {"BWP", 2},
    {"BYN", 2}, {"BZD", 2}, {"CAD", 2}, {"CDF", 2}, {"CHE", 2}, {"CHF", 2}, {"CHW", 2}, {"CLF", 4},
    {"CLP", 0}, {"CNY", 2}, {"COP", 2}, {"COU", 2}, {"CRC", 2}, {"CUC", 2}, {"CUP", 2}, {"CVE", 2},
    {"CZK", 2}, {"DJF", 0}, {"DKK", 2}, {"DOP", 2}, {"DZD", 2}, {"EGP", 2}, {"ERN", 2}, {"ETB", 2},
    {"EUR", 2}, {"FJD", 2}, {"FKP", 2}, {"GBP", 2}, {"GEL", 2}, {"GHS", 2}, {"GIP", 2}, {"GMD", 2},
    {"GNF", 0}, {"GTQ", 2}, {"GYD", 2}, {"HKD", 2}, {"HNL", 2}, {"HTG", 2}, {"HUF", 2}, {"IDR", 2},
    {"ILS", 2}, {"INR", 2}, {"IQD", 3}, {"IRR", 2}, {"ISK", 0}, {"JMD", 2}, {"JOD", 3}, {"JPY", 0},
    {"KES", 2}, {"KGS", 2}, {"KHR", 2}, {"KMF", 0}, {"KPW", 2}, {"KRW", 0}, {"KWD", 3}, {"KYD", 2},
    {"KZT", 2}, {"LAK", 2}, {"LBP", 2}, {"LKR", 2}, {"LRD", 2}, {"LSL", 2}, {"LYD", 3}, {"MAD", 2},
    {"MDL", 2}, {"MGA", 2}, {"MKD", 2}, {"MMK", 2}, {"MNT", 2}, {"MOP", 2}, {"MRU", 2}, {"MUR", 2},
    {"MVR", 2}, {"MWK", 2}, {"MXN", 2}, {"MXV", 2}, {"MYR", 2}, {"MZN", 2}, {"NAD", 2}, {"NGN", 2},
    {"NIO", 2}, {"NOK", 2}, {"NPR", 2}, {"NZD", 2}, {"OMR", 3}, {"PAB", 2}, {"PEN", 2}, {"PGK", 2},
    {"PHP", 2}, {"PKR", 2}, {"PLN", 2}, {"PYG", 0}, {"QAR", 2}, {"RON", 2}, {"RSD", 2}, {"RUB", 2},
    {"RWF", 0}, {"SAR", 2}, {"SBD", 2}, {"SCR", 2}, {"SDG", 2}, {"SEK", 2}, {"SGD", 2}, {"SHP", 2},
    {"SLE", 2}, {"SLL", 2}, {"SOS", 2}, {"SRD", 2}, {"SSP", 2}, {"STN", 2}, {"SVC", 2}, {"SYP", 2},
    {"SZL", 2}, {"THB", 2}, {"TJS", 2}, {"TMT", 2}, {"TND", 3}, {"TOP", 2}, {"TRY", 2}, {"TTD", 2},
    {"TWD", 2}, {"TZS", 2}, {"UAH", 2}, {"UGX", 0}, {"USD", 2}, {"USN", 2}, {"UYI", 0}, {"UYU", 2},
    {"UYW", 4}, {"UZS", 2}, {"VED", 2}, {"VES", 2}, {"VND", 0}, {"VUV", 0}, {"WST", 2}, {"XAF", 0},
    {"XAG", 2}, {"XAU", 2}, {"XBA", 2}, {"XBB", 2}, {"XBC", 2}, {"XBD", 2}, {"XCD", 2}, {"XCG", 2},
    {"XDR", 2}, {"XOF", 0}, {"XPD", 2}, {"XPF", 0}, {"XPT", 2}, {"XSU", 2}, {"XTS", 2}, {"XUA", 2},
    {"YER", 2}, {"ZAR", 2}, {"ZMW", 2}, {"ZWG", 2}, {"ZWL", 2},
};

const IsoCurrency* find_iso(std::string_view code) noexcept {
    if (code.size() != 3) return nullptr;
    const auto* first = std::begin(kIso4217);
    const auto* last = std::end(kIso4217);
    const auto* it = std::lower_bound(first, last, code, [](const IsoCurrency& c, std::string_view k) {
        return std::string_view(c.code, 3) < k;
    });
    return (it != last && std::string_view(it->code, 3) == code) ? it : nullptr;
}

const IsoCurrency* find_iso(CurrencyCode c) noexcept {
    const auto v = static_cast<uint16_t>(c);
    if (v == 0 || v > 17576) return nullptr;
    const uint16_t k = static_cast<uint16_t>(v - 1);
    const char code[3] = {static_cast<char>('A' + k / 676), static_cast<char>('A' + (k / 26) % 26),
                          static_cast<char>('A' + k % 26)};
    return find_iso(std::string_view(code, 3));
}

} // namespace

std::string_view to_string(CurrencyCode c) noexcept {
    const IsoCurrency* iso = find_iso(c);
    return iso ? std::string_view(iso->code, 3) : std::string_view{};
}

std::optional<CurrencyCode> parse_currency(std::string_view s) noexcept {
    s = trim_sv(s);
    if (s.size() != 3) return std::nullopt;
    std::string code(s);
    const std::string up = ascii_upper(code);
    // Lower-case spellings are only accepted for the original four codes, so unit tokens
    // such as "all" or "cup" never silently turn into currencies.
    const bool legacy = up == "KRW" || up == "USD" || up == "EUR" || up == "JPY";
    if (!legacy && code != up) return std::nullopt;
    const IsoCurrency* iso = find_iso(up);
    if (!iso) return std::nullopt;
    return static_cast<CurrencyCode>(currency_key(iso->code[0], iso->code[1], iso->code[2]));
}

int currency_minor_units(CurrencyCode c) noexcept {
    const IsoCurrency* iso = find_iso(c);
    return iso ? iso->minor : 2;
}

std::vector<std::string_view> iso4217_codes() {
    std::vector<std::string_view> out;
    out.reserve(std::size(kIso4217));
    for (const auto& c : kIso4217) out.emplace_back(c.code, 3);
    return out;
}

Unit Unit::currency_unit(CurrencyCode c) {
    Unit u;
    if (c == CurrencyCode::None) return u;
    u.currency = c;
    u.currency_exp = 1;
    u.symbol = std::string(aegis::to_string(c));
    return u;
}

// ============================================================================
// Unit Implementation
// ============================================================================
namespace {

std::optional<Unit> parse_single_atom(std::string_view tok) {
    tok = trim_sv(tok);
    if (tok.empty() || tok == "1") return Unit{};

    int exp = 1;
    if (auto caret = tok.find('^'); caret != std::string_view::npos) {
        auto exp_sv = tok.substr(caret + 1);
        int parsed_exp = 0;
        auto [ptr, ec] = std::from_chars(exp_sv.data(), exp_sv.data() + exp_sv.size(), parsed_exp);
        if (ec != std::errc{} || ptr != exp_sv.data() + exp_sv.size() || parsed_exp < -4 || parsed_exp > 4) {
            return std::nullopt;
        }
        exp = parsed_exp;
        tok = tok.substr(0, caret);
    }

    Unit u;
    if (tok == "kg") { u.mass = static_cast<int8_t>(exp); u.scale_to_base = 1.0; u.symbol = "kg"; }
    else if (tok == "g") { u.mass = static_cast<int8_t>(exp); u.scale_to_base = std::pow(1e-3, exp); u.symbol = "g"; }
    else if (tok == "m") { u.length = static_cast<int8_t>(exp); u.scale_to_base = 1.0; u.symbol = "m"; }
    else if (tok == "km") { u.length = static_cast<int8_t>(exp); u.scale_to_base = std::pow(1e3, exp); u.symbol = "km"; }
    else if (tok == "cm") { u.length = static_cast<int8_t>(exp); u.scale_to_base = std::pow(1e-2, exp); u.symbol = "cm"; }
    else if (tok == "mm") { u.length = static_cast<int8_t>(exp); u.scale_to_base = std::pow(1e-3, exp); u.symbol = "mm"; }
    else if (tok == "s") { u.time = static_cast<int8_t>(exp); u.scale_to_base = 1.0; u.symbol = "s"; }
    else if (tok == "ms") { u.time = static_cast<int8_t>(exp); u.scale_to_base = std::pow(1e-3, exp); u.symbol = "ms"; }
    else if (tok == "min") { u.time = static_cast<int8_t>(exp); u.scale_to_base = std::pow(60.0, exp); u.symbol = "min"; }
    else if (tok == "h" || tok == "hr") { u.time = static_cast<int8_t>(exp); u.scale_to_base = std::pow(3600.0, exp); u.symbol = "h"; }
    else if (tok == "K") { u.temp = static_cast<int8_t>(exp); u.scale_to_base = 1.0; u.symbol = "K"; }
    else if (tok == "N") {
        u.mass = static_cast<int8_t>(1 * exp);
        u.length = static_cast<int8_t>(1 * exp);
        u.time = static_cast<int8_t>(-2 * exp);
        u.scale_to_base = 1.0;
        u.symbol = "N";
    }
    else if (tok == "J") {
        u.mass = static_cast<int8_t>(1 * exp);
        u.length = static_cast<int8_t>(2 * exp);
        u.time = static_cast<int8_t>(-2 * exp);
        u.scale_to_base = 1.0;
        u.symbol = "J";
    }
    else if (tok == "W") {
        u.mass = static_cast<int8_t>(1 * exp);
        u.length = static_cast<int8_t>(2 * exp);
        u.time = static_cast<int8_t>(-3 * exp);
        u.scale_to_base = 1.0;
        u.symbol = "W";
    }
    else if (tok == "%") {
        u.scale_to_base = std::pow(0.01, exp);
        u.symbol = "%";
    }
    else if (auto cur = parse_currency(tok); cur.has_value()) {
        u.currency = *cur;
        u.currency_exp = static_cast<int8_t>(exp);
        u.scale_to_base = 1.0;
        u.symbol = std::string(aegis::to_string(*cur));
    }
    else {
        return std::nullopt;
    }

    if (exp != 1) {
        u.symbol += "^" + std::to_string(exp);
    }
    return u;
}

std::string build_canonical_symbol(const Unit& u) {
    if (u.is_dimensionless()) {
        return u.symbol;
    }
    if (u.mass == 1 && u.length == 1 && u.time == -2 && u.temp == 0 && u.currency_exp == 0 &&
        std::abs(u.scale_to_base - 1.0) < 1e-12) {
        return "N";
    }

    std::string num, den;
    auto push_part = [&](std::string_view name, int8_t e) {
        if (e == 0) return;
        std::string& target = (e > 0) ? num : den;
        int abs_e = e > 0 ? e : -e;
        if (!target.empty()) target.push_back('*');
        target += name;
        if (abs_e > 1) {
            target.push_back('^');
            target += std::to_string(abs_e);
        }
    };

    if (u.currency != CurrencyCode::None && u.currency_exp != 0) {
        push_part(aegis::to_string(u.currency), u.currency_exp);
    }
    push_part("kg", u.mass);
    push_part("m", u.length);
    push_part("s", u.time);
    push_part("K", u.temp);

    if (num.empty() && den.empty()) return "";
    if (den.empty()) return num;
    if (num.empty()) return "1/" + den;
    return num + "/" + den;
}

} // namespace

bool Unit::same_dimensions(const Unit& other) const noexcept {
    CurrencyCode c1 = (currency_exp == 0) ? CurrencyCode::None : currency;
    CurrencyCode c2 = (other.currency_exp == 0) ? CurrencyCode::None : other.currency;
    return mass == other.mass &&
           length == other.length &&
           time == other.time &&
           temp == other.temp &&
           currency_exp == other.currency_exp &&
           c1 == c2;
}

bool Unit::is_compatible_for_add(const Unit& other) const noexcept {
    return same_dimensions(other);
}

double Unit::conversion_factor_to(const Unit& target) const noexcept {
    if (target.scale_to_base == 0.0) return 1.0;
    return scale_to_base / target.scale_to_base;
}

std::optional<Unit> Unit::multiply(const Unit& rhs, double& out_numeric_factor) const {
    out_numeric_factor = 1.0;
    CurrencyCode c1 = (currency_exp == 0) ? CurrencyCode::None : currency;
    CurrencyCode c2 = (rhs.currency_exp == 0) ? CurrencyCode::None : rhs.currency;

    if (c1 != CurrencyCode::None && c2 != CurrencyCode::None && c1 != c2) {
        return std::nullopt;
    }

    if (rhs.is_dimensionless()) {
        out_numeric_factor = rhs.scale_to_base;
        return *this;
    }
    if (is_dimensionless()) {
        out_numeric_factor = scale_to_base;
        return rhs;
    }

    Unit res;
    res.mass = static_cast<int8_t>(mass + rhs.mass);
    res.length = static_cast<int8_t>(length + rhs.length);
    res.time = static_cast<int8_t>(time + rhs.time);
    res.temp = static_cast<int8_t>(temp + rhs.temp);
    res.currency_exp = static_cast<int8_t>(currency_exp + rhs.currency_exp);
    res.currency = (res.currency_exp == 0) ? CurrencyCode::None : (c1 != CurrencyCode::None ? c1 : c2);
    res.scale_to_base = 1.0;
    out_numeric_factor = scale_to_base * rhs.scale_to_base;
    res.symbol = build_canonical_symbol(res);
    return res;
}

std::optional<Unit> Unit::divide(const Unit& rhs, double& out_numeric_factor) const {
    out_numeric_factor = 1.0;
    CurrencyCode c1 = (currency_exp == 0) ? CurrencyCode::None : currency;
    CurrencyCode c2 = (rhs.currency_exp == 0) ? CurrencyCode::None : rhs.currency;

    if (c1 != CurrencyCode::None && c2 != CurrencyCode::None && c1 != c2) {
        return std::nullopt;
    }

    if (rhs.is_dimensionless()) {
        out_numeric_factor = 1.0 / rhs.scale_to_base;
        return *this;
    }

    Unit res;
    res.mass = static_cast<int8_t>(mass - rhs.mass);
    res.length = static_cast<int8_t>(length - rhs.length);
    res.time = static_cast<int8_t>(time - rhs.time);
    res.temp = static_cast<int8_t>(temp - rhs.temp);
    res.currency_exp = static_cast<int8_t>(currency_exp - rhs.currency_exp);
    res.currency = (res.currency_exp == 0) ? CurrencyCode::None : (c1 != CurrencyCode::None ? c1 : c2);
    res.scale_to_base = 1.0;
    out_numeric_factor = scale_to_base / rhs.scale_to_base;
    res.symbol = build_canonical_symbol(res);
    return res;
}

std::string Unit::to_string() const {
    if (!symbol.empty()) return symbol;
    return build_canonical_symbol(*this);
}

std::optional<Unit> Unit::parse(std::string_view raw) {
    auto s = trim_sv(raw);
    if (s.empty()) return Unit{};

    // Split on '/' for numerator / denominator (single slash or compound)
    Unit acc;
    bool in_denom = false;
    size_t i = 0;
    while (i < s.size()) {
        size_t next_mul = s.find('*', i);
        size_t next_div = s.find('/', i);
        size_t sep = std::min(next_mul, next_div);
        std::string_view part = (sep == std::string_view::npos) ? s.substr(i) : s.substr(i, sep - i);
        auto atom = parse_single_atom(part);
        if (!atom) return std::nullopt;

        if (!in_denom) {
            if (acc.currency_exp != 0 && atom->currency_exp != 0 && acc.currency != atom->currency) {
                return std::nullopt;
            }
            acc.mass = static_cast<int8_t>(acc.mass + atom->mass);
            acc.length = static_cast<int8_t>(acc.length + atom->length);
            acc.time = static_cast<int8_t>(acc.time + atom->time);
            acc.temp = static_cast<int8_t>(acc.temp + atom->temp);
            acc.currency_exp = static_cast<int8_t>(acc.currency_exp + atom->currency_exp);
            if (atom->currency_exp != 0) acc.currency = atom->currency;
            acc.scale_to_base *= atom->scale_to_base;
        } else {
            if (acc.currency_exp != 0 && atom->currency_exp != 0 && acc.currency != atom->currency) {
                return std::nullopt;
            }
            acc.mass = static_cast<int8_t>(acc.mass - atom->mass);
            acc.length = static_cast<int8_t>(acc.length - atom->length);
            acc.time = static_cast<int8_t>(acc.time - atom->time);
            acc.temp = static_cast<int8_t>(acc.temp - atom->temp);
            acc.currency_exp = static_cast<int8_t>(acc.currency_exp - atom->currency_exp);
            if (atom->currency_exp != 0 && acc.currency == CurrencyCode::None) acc.currency = atom->currency;
            acc.scale_to_base /= atom->scale_to_base;
        }

        if (sep == std::string_view::npos) break;
        // Everything after the first '/' is in the denominator ("W/m*K" = W/(m*K), the engineering
        // convention). build_canonical_symbol writes "kg/m*s^2" for kg/(m*s^2), so reading the
        // '*' as a return to the numerator turned s^-2 into s^+2 on every round trip.
        in_denom = in_denom || (s[sep] == '/');
        i = sep + 1;
    }

    if (acc.currency_exp == 0) acc.currency = CurrencyCode::None;
    acc.symbol = std::string(s);
    return acc;
}

// ============================================================================
// IsoDate Implementation (Strict YYYY-MM-DD)
// ============================================================================
std::optional<IsoDate> IsoDate::parse(std::string_view raw) noexcept {
    auto s = trim_sv(raw);
    // "YYYY-MM-DD HH:MM[:SS]" or "YYYY-MM-DDTHH:MM[:SS]" is a date-time
    int32_t time_secs = -1;
    if (s.size() == 16 || s.size() == 19) {
        const char sep = s[10];
        if (sep != ' ' && sep != 'T') return std::nullopt;
        auto two = [&](size_t at, int32_t& out) {
            if (!(s[at] >= '0' && s[at] <= '9' && s[at + 1] >= '0' && s[at + 1] <= '9')) return false;
            out = (s[at] - '0') * 10 + (s[at + 1] - '0');
            return true;
        };
        int32_t hh = 0, mm = 0, ss = 0;
        if (!two(11, hh) || s[13] != ':' || !two(14, mm)) return std::nullopt;
        if (s.size() == 19 && (s[16] != ':' || !two(17, ss))) return std::nullopt;
        if (hh > 23 || mm > 59 || ss > 59) return std::nullopt;
        time_secs = hh * 3600 + mm * 60 + ss;
        s = s.substr(0, 10);
    }
    if (s.size() != 10 || s[4] != '-' || s[7] != '-') return std::nullopt;

    auto parse_digits = [](std::string_view d, int32_t& out) -> bool {
        for (char c : d) {
            if (c < '0' || c > '9') return false;
        }
        auto [ptr, ec] = std::from_chars(d.data(), d.data() + d.size(), out);
        return ec == std::errc{} && ptr == d.data() + d.size();
    };

    int32_t y = 0, m = 0, d = 0;
    if (!parse_digits(s.substr(0, 4), y) ||
        !parse_digits(s.substr(5, 2), m) ||
        !parse_digits(s.substr(8, 2), d)) {
        return std::nullopt;
    }
    if (y < 1 || y > 9999 || m < 1 || m > 12 || d < 1) return std::nullopt;

    static constexpr std::array<int, 12> kDays{31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31};
    int max_day = kDays[static_cast<size_t>(m - 1)];
    if (m == 2 && ((y % 4 == 0 && y % 100 != 0) || (y % 400 == 0))) {
        max_day = 29;
    }
    if (d > max_day) return std::nullopt;

    return IsoDate{y, static_cast<uint8_t>(m), static_cast<uint8_t>(d), time_secs};
}

IsoDate IsoDate::from_days_secs(int64_t days, int64_t secs) noexcept {
    int64_t carry = secs >= 0 ? secs / 86400 : -((86399 - secs) / 86400);
    secs -= carry * 86400;
    IsoDate out = from_days(days + carry);
    out.secs = static_cast<int32_t>(secs);
    return out;
}

std::string IsoDate::to_string() const {
    char buf[32]{};
    if (secs < 0) {
        std::snprintf(buf, sizeof(buf), "%04d-%02u-%02u", year, static_cast<unsigned>(month), static_cast<unsigned>(day));
    } else if (secs % 60 == 0) {
        std::snprintf(buf, sizeof(buf), "%04d-%02u-%02u %02d:%02d", year, static_cast<unsigned>(month),
                      static_cast<unsigned>(day), secs / 3600, secs / 60 % 60);
    } else {
        std::snprintf(buf, sizeof(buf), "%04d-%02u-%02u %02d:%02d:%02d", year, static_cast<unsigned>(month),
                      static_cast<unsigned>(day), secs / 3600, secs / 60 % 60, secs % 60);
    }
    return std::string(buf);
}

// Howard Hinnant's days-from-civil / civil-from-days algorithms (exact for all Gregorian dates)
int64_t IsoDate::to_days() const noexcept {
    int64_t y = year;
    const int64_t m = month;
    const int64_t d = day;
    y -= (m <= 2) ? 1 : 0;
    const int64_t era = (y >= 0 ? y : y - 399) / 400;
    const int64_t yoe = y - era * 400;
    const int64_t doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;
    const int64_t doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return era * 146097 + doe - 719468;
}

IsoDate IsoDate::from_days(int64_t z) noexcept {
    z += 719468;
    const int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    const int64_t doe = z - era * 146097;
    const int64_t yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    int64_t y = yoe + era * 400;
    const int64_t doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    const int64_t mp = (5 * doy + 2) / 153;
    const int64_t d = doy - (153 * mp + 2) / 5 + 1;
    const int64_t m = mp + (mp < 10 ? 3 : -9);
    y += (m <= 2) ? 1 : 0;
    return IsoDate{static_cast<int32_t>(y), static_cast<uint8_t>(m), static_cast<uint8_t>(d)};
}

std::optional<IsoDate> IsoDate::from_ymd(int64_t y, int64_t m, int64_t d) noexcept {
    int64_t m0 = m - 1;
    int64_t carry = m0 >= 0 ? m0 / 12 : -((11 - m0) / 12);
    y += carry;
    m0 -= carry * 12;
    if (y < 1 || y > 9999) return std::nullopt;
    IsoDate first{static_cast<int32_t>(y), static_cast<uint8_t>(m0 + 1), 1};
    IsoDate out = from_days(first.to_days() + (d - 1));
    if (out.year < 1 || out.year > 9999) return std::nullopt;
    return out;
}

double IsoDate::to_excel_serial() const noexcept {
    // Serial 0 = 1899-12-30 for dates after 1900-02-28; Excel's phantom 1900-02-29 occupies serial 60
    static const int64_t base = IsoDate{1899, 12, 30}.to_days();
    int64_t serial = to_days() - base;
    if (serial <= 60) serial -= 1;
    return static_cast<double>(serial) + (secs > 0 ? secs / 86400.0 : 0.0);
}

std::optional<IsoDate> IsoDate::from_excel_serial(double serial) noexcept {
    if (!std::isfinite(serial) || serial < 1.0 || serial > 2958465.0) return std::nullopt;
    int64_t s = static_cast<int64_t>(std::floor(serial));
    // A fractional serial carries a time of day, rounded to the second
    int64_t tsec = -1;
    if (serial != std::floor(serial)) {
        tsec = std::llround((serial - std::floor(serial)) * 86400.0);
        if (tsec >= 86400) {
            tsec -= 86400;
            ++s;
        }
    }
    static const int64_t base = IsoDate{1899, 12, 30}.to_days();
    IsoDate out;
    if (s == 60) out = IsoDate{1900, 2, 28}; // phantom 1900-02-29 maps to the nearest real day
    else {
        if (s < 60) s += 1;
        out = from_days(base + s);
    }
    out.secs = static_cast<int32_t>(tsec);
    return out;
}

// ============================================================================
// CellCoord Implementation
// ============================================================================
std::string CellCoord::to_a1() const {
    std::string col_str;
    uint32_t c = col;
    while (true) {
        col_str.push_back(static_cast<char>('A' + (c % 26)));
        if (c < 26) break;
        c = c / 26 - 1;
    }
    std::reverse(col_str.begin(), col_str.end());
    return col_str + std::to_string(row + 1);
}

std::optional<CellCoord> CellCoord::from_a1(std::string_view raw) noexcept {
    auto s = trim_sv(raw);
    if (s.size() < 2) return std::nullopt;

    size_t i = 0;
    if (s[i] == '$') ++i;
    uint32_t col = 0;
    size_t col_letters = 0;
    while (i < s.size() && std::isalpha(static_cast<unsigned char>(s[i]))) {
        char up = static_cast<char>(std::toupper(static_cast<unsigned char>(s[i])));
        if (col_letters > 5) return std::nullopt;
        col = col * 26U + static_cast<uint32_t>(up - 'A' + 1);
        ++col_letters;
        ++i;
    }
    // Excel's last column is XFD (16,384). Longer letter runs such as "BLIMIT3" are names, not cells:
    // accepting them made ranges like A1:BLIMIT3 span tens of millions of columns.
    if (col_letters == 0 || col_letters > 3 || col > 16384) return std::nullopt;
    if (i < s.size() && s[i] == '$') ++i;
    if (i >= s.size()) return std::nullopt;

    auto row_sv = s.substr(i);
    for (char c : row_sv) {
        if (c < '0' || c > '9') return std::nullopt;
    }
    uint64_t row_1 = 0;
    auto [ptr, ec] = std::from_chars(row_sv.data(), row_sv.data() + row_sv.size(), row_1);
    if (ec != std::errc{} || ptr != row_sv.data() + row_sv.size() || row_1 == 0) {
        return std::nullopt;
    }
    return CellCoord{row_1 - 1, col - 1};
}

// ============================================================================
// CellValue Implementation
// ============================================================================
StrongType CellValue::inferred_type() const noexcept {
    if (is_int()) return StrongType::Int64;
    if (is_double()) return StrongType::Double;
    if (is_decimal()) return StrongType::Decimal128;
    if (is_string()) return StrongType::String;
    if (is_date()) return StrongType::IsoDate;
    if (is_bool()) return StrongType::Bool;
    return StrongType::Any;
}

std::optional<double> CellValue::as_double() const noexcept {
    if (is_int()) return static_cast<double>(std::get<int64_t>(data));
    if (is_double()) return std::get<double>(data);
    if (is_decimal()) return std::get<Decimal128>(data).to_double();
    if (is_bool()) return std::get<bool>(data) ? 1.0 : 0.0;
    return std::nullopt;
}

std::optional<Decimal128> CellValue::as_decimal() const noexcept {
    if (is_decimal()) return std::get<Decimal128>(data);
    if (is_int()) return Decimal128::from_int64(std::get<int64_t>(data));
    if (is_double()) return Decimal128::from_double(std::get<double>(data));
    return std::nullopt;
}

std::string CellValue::to_raw_string() const {
    if (is_empty()) return "";
    if (is_int()) return std::to_string(std::get<int64_t>(data));
    if (is_double()) {
        double v = std::get<double>(data);
        if (std::floor(v) == v && std::abs(v) < 1e15) {
            return std::to_string(static_cast<int64_t>(v));
        }
        char buf[64]{};
        auto [ptr, ec] = std::to_chars(buf, buf + sizeof(buf), v, std::chars_format::general, 10);
        return ec == std::errc{} ? std::string(buf, ptr) : std::string();
    }
    if (is_decimal()) return std::get<Decimal128>(data).to_string();
    if (is_string()) return std::get<std::string>(data);
    if (is_date()) return std::get<IsoDate>(data).to_string();
    if (is_bool()) return std::get<bool>(data) ? "TRUE" : "FALSE";
    if (is_error()) return std::string(aegis::to_string(std::get<ErrorCode>(data)));
    return "";
}

std::string format_double_roundtrip(double v) {
    if (!std::isfinite(v)) return std::isnan(v) ? "NaN" : (v > 0 ? "Infinity" : "-Infinity");
    if (v == 0.0) return "0";
    // Shortest digits that parse back to the identical double. Fixed notation keeps the result
    // readable by the strict value parser, which intentionally rejects exponents ("1E5" stays text).
    std::array<char, 1100> buf{};
    auto [ptr, ec] = std::to_chars(buf.data(), buf.data() + buf.size(), v, std::chars_format::fixed);
    if (ec != std::errc{}) {
        char tmp[64]{};
        auto [p2, ec2] = std::to_chars(tmp, tmp + sizeof(tmp), v, std::chars_format::general, 17);
        return ec2 == std::errc{} ? std::string(tmp, p2) : std::string();
    }
    return std::string(buf.data(), ptr);
}

std::string CellValue::to_storage_string(bool include_unit) const {
    if (!is_double()) return include_unit ? to_display_string(true) : to_raw_string();
    std::string base = format_double_roundtrip(std::get<double>(data));
    if (include_unit) {
        std::string u = unit.to_string();
        if (!u.empty()) base += " " + u;
    }
    return base;
}

std::string CellValue::to_text_value() const {
    if (is_double()) {
        double v = std::get<double>(data);
        if (std::floor(v) == v && std::abs(v) < 1e15) return std::to_string(static_cast<int64_t>(v));
        char buf[64]{};
        auto [ptr, ec] = std::to_chars(buf, buf + sizeof(buf), v, std::chars_format::general, 15);
        return ec == std::errc{} ? std::string(buf, ptr) : std::string();
    }
    return to_raw_string();
}

std::u32string utf8_to_u32(std::string_view s) {
    std::u32string out;
    out.reserve(s.size());
    size_t i = 0;
    while (i < s.size()) {
        const auto c = static_cast<unsigned char>(s[i]);
        char32_t cp = 0;
        size_t extra = 0;
        if (c < 0x80) { cp = c; }
        else if ((c & 0xE0) == 0xC0) { cp = c & 0x1F; extra = 1; }
        else if ((c & 0xF0) == 0xE0) { cp = c & 0x0F; extra = 2; }
        else if ((c & 0xF8) == 0xF0) { cp = c & 0x07; extra = 3; }
        else { out.push_back(0xFFFD); ++i; continue; }
        bool bad = (i + extra >= s.size());
        for (size_t k = 1; !bad && k <= extra; ++k) {
            const auto cc = static_cast<unsigned char>(s[i + k]);
            if ((cc & 0xC0) != 0x80) bad = true;
            else cp = (cp << 6) | (cc & 0x3F);
        }
        if (bad) { out.push_back(0xFFFD); ++i; continue; }
        out.push_back(cp);
        i += extra + 1;
    }
    return out;
}

std::string u32_to_utf8(std::u32string_view s) {
    std::string out;
    out.reserve(s.size());
    for (char32_t cp : s) {
        if (cp < 0x80) {
            out.push_back(static_cast<char>(cp));
        } else if (cp < 0x800) {
            out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else if (cp < 0x10000) {
            out.push_back(static_cast<char>(0xE0 | (cp >> 12)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else {
            out.push_back(static_cast<char>(0xF0 | (cp >> 18)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        }
    }
    return out;
}

bool is_valid_utf8(std::string_view s) noexcept {
    size_t i = 0;
    while (i < s.size()) {
        const auto c = static_cast<unsigned char>(s[i]);
        if (c < 0x80) {
            ++i;
            continue;
        }
        size_t extra = 0;
        uint32_t cp = 0, min = 0;
        if (c >= 0xC2 && c <= 0xDF) { extra = 1; cp = c & 0x1F; min = 0x80; }
        else if ((c & 0xF0) == 0xE0) { extra = 2; cp = c & 0x0F; min = 0x800; }
        else if (c >= 0xF0 && c <= 0xF4) { extra = 3; cp = c & 0x07; min = 0x10000; }
        else return false; // continuation byte, 0xC0/0xC1 overlong lead or 0xF5..0xFF
        if (s.size() - i <= extra) return false;
        for (size_t k = 1; k <= extra; ++k) {
            const auto cc = static_cast<unsigned char>(s[i + k]);
            if ((cc & 0xC0) != 0x80) return false;
            cp = (cp << 6) | (cc & 0x3F);
        }
        if (cp < min || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF)) return false;
        i += extra + 1;
    }
    return true;
}

size_t utf8_length(std::string_view s) noexcept {
    size_t n = 0;
    for (char ch : s) {
        if ((static_cast<unsigned char>(ch) & 0xC0) != 0x80) ++n;
    }
    return n;
}

std::string CellValue::to_display_string(bool include_unit) const {
    std::string base = to_raw_string();
    if (base.empty() || is_error() || is_string() || is_date() || is_bool()) {
        return base;
    }
    if (include_unit) {
        std::string u = unit.to_string();
        if (!u.empty()) {
            base += " " + u;
        }
    }
    return base;
}

// ============================================================================
// Strict Input Parsing (Anti-Mangling for "00123", "1-2", Strict Typed Columns)
// ============================================================================
namespace {

bool has_leading_zero_identifier(std::string_view num_token) noexcept {
    if (!num_token.empty() && (num_token.front() == '+' || num_token.front() == '-')) {
        num_token.remove_prefix(1);
    }
    // Preserve codes like "00123" or "07" as strings in Any mode, while allowing "0" and "0.5"
    return num_token.size() >= 2 && num_token[0] == '0' && num_token[1] >= '0' && num_token[1] <= '9';
}

bool split_number_and_optional_unit(std::string_view s, std::string_view& num_part, std::optional<Unit>& inline_unit) {
    s = trim_sv(s);
    if (s.empty()) return false;

    size_t i = 0;
    if (s[i] == '+' || s[i] == '-') ++i;
    size_t digits = 0;
    bool seen_dot = false;
    while (i < s.size()) {
        char c = s[i];
        if (c >= '0' && c <= '9') {
            ++digits;
            ++i;
        } else if (c == '.' && !seen_dot) {
            seen_dot = true;
            ++i;
        } else {
            break;
        }
    }
    if (digits == 0) return false;
    num_part = s.substr(0, i);
    auto rest = trim_sv(s.substr(i));
    if (rest.empty()) {
        inline_unit = std::nullopt;
        return true;
    }
    auto u = Unit::parse(rest);
    if (!u) return false;
    inline_unit = *u;
    return true;
}

bool parse_strict_i64(std::string_view s, int64_t& out) noexcept {
    if (s.empty()) return false;
    for (size_t i = 0; i < s.size(); ++i) {
        if (i == 0 && (s[i] == '-' || s[i] == '+')) continue;
        if (s[i] < '0' || s[i] > '9') return false;
    }
    auto [ptr, ec] = std::from_chars(s.data(), s.data() + s.size(), out);
    return ec == std::errc{} && ptr == s.data() + s.size();
}

bool parse_strict_f64(std::string_view s, double& out) noexcept {
    if (s.empty()) return false;
    auto [ptr, ec] = std::from_chars(s.data(), s.data() + s.size(), out);
    return ec == std::errc{} && ptr == s.data() + s.size() && std::isfinite(out);
}

} // namespace

std::string cell_input_text(const CellValue& value) {
    auto raw = value.to_storage_string(true);
    if (value.is_string()) {
        auto text = trim_sv(raw);
        if (raw.empty() || raw.front() == static_cast<char>(39) || text.starts_with("=") || parse_error_literal(text) ||
            !parse_strict_value(raw, StrongType::Any, {}).value.is_string())
            raw.insert(raw.begin(), static_cast<char>(39));
    }
    return raw;
}

ParseResult parse_cell_input(std::string_view raw, StrongType type, const Unit& unit) {
    if (type == StrongType::Any || type == StrongType::String) {
        if (!raw.empty() && raw.front() == static_cast<char>(39))
            return {true, CellValue::from_string(std::string(raw.substr(1))), ""};
        if (type == StrongType::Any)
            if (auto error = parse_error_literal(raw)) return {true, CellValue::from_error(*error), ""};
    }
    return parse_strict_value(raw, type, unit);
}

ParseResult parse_strict_value(std::string_view raw, StrongType target_type, const Unit& col_unit) {
    std::string_view trimmed = trim_sv(raw);
    if (trimmed.empty()) {
        return {true, CellValue::empty(), ""};
    }

    if (target_type == StrongType::String) {
        return {true, CellValue::from_string(std::string(raw)), ""};
    }

    if (target_type == StrongType::IsoDate) {
        auto d = IsoDate::parse(trimmed);
        if (!d) {
            return {false, CellValue::from_error(ErrorCode::TypeError),
                    "Expected strict ISO-Date YYYY-MM-DD (got '" + std::string(trimmed) + "')"};
        }
        return {true, CellValue::from_date(*d), ""};
    }

    if (target_type == StrongType::Bool) {
        auto u = ascii_upper(trimmed);
        if (u == "TRUE") return {true, CellValue::from_bool(true), ""};
        if (u == "FALSE") return {true, CellValue::from_bool(false), ""};
        return {false, CellValue::from_error(ErrorCode::TypeError),
                "Expected Bool TRUE/FALSE (got '" + std::string(trimmed) + "')"};
    }

    if (target_type == StrongType::Int64 || target_type == StrongType::Double || target_type == StrongType::Decimal128) {
        std::string_view num_sv;
        std::optional<Unit> inline_unit;
        if (!split_number_and_optional_unit(trimmed, num_sv, inline_unit)) {
            return {false, CellValue::from_error(ErrorCode::TypeError),
                    "Invalid numeric literal for " + std::string(to_string(target_type)) + ": '" + std::string(trimmed) + "'"};
        }

        Unit eff_unit = col_unit;
        if (inline_unit.has_value()) {
            if (!col_unit.is_empty() && !col_unit.is_compatible_for_add(*inline_unit)) {
                return {false, CellValue::from_error(ErrorCode::UnitMismatch),
                        "Unit mismatch: expected '" + col_unit.to_string() + "', got '" + inline_unit->to_string() + "'"};
            }
            eff_unit = *inline_unit;
        }

        if (target_type == StrongType::Int64) {
            int64_t val = 0;
            if (!parse_strict_i64(num_sv, val)) {
                return {false, CellValue::from_error(ErrorCode::TypeError),
                        "Expected Int64 integer (got '" + std::string(num_sv) + "')"};
            }
            if (inline_unit.has_value() && !col_unit.is_empty() && !(eff_unit == col_unit)) {
                double converted = static_cast<double>(val) * eff_unit.conversion_factor_to(col_unit);
                if (std::floor(converted) != converted) {
                    return {false, CellValue::from_error(ErrorCode::TypeError),
                            "Unit conversion produces non-integer value for Int64 column"};
                }
                val = static_cast<int64_t>(converted);
                eff_unit = col_unit;
            }
            return {true, CellValue::from_int(val, eff_unit), ""};
        }

        if (target_type == StrongType::Double) {
            double val = 0.0;
            if (!parse_strict_f64(num_sv, val)) {
                return {false, CellValue::from_error(ErrorCode::TypeError),
                        "Expected Double (got '" + std::string(num_sv) + "')"};
            }
            if (inline_unit.has_value() && !col_unit.is_empty() && !(eff_unit == col_unit)) {
                val *= eff_unit.conversion_factor_to(col_unit);
                eff_unit = col_unit;
            }
            return {true, CellValue::from_double(val, eff_unit), ""};
        }

        auto dec = Decimal128::parse(num_sv);
        if (!dec) {
            return {false, CellValue::from_error(ErrorCode::TypeError),
                    "Invalid Decimal128 literal (got '" + std::string(num_sv) + "')"};
        }
        if (inline_unit.has_value() && !col_unit.is_empty() && !(eff_unit == col_unit)) {
            const double conv = eff_unit.conversion_factor_to(col_unit);
            std::optional<Decimal128> converted;
            if (auto factor = exact_decimal_factor(conv)) {
                try { converted = *dec * *factor; } catch (...) {}
            } else if (auto d = Decimal128::from_double(dec->to_double() * conv)) {
                const double want = dec->to_double() * conv;
                if (!d->is_zero() && std::abs(d->to_double() - want) <= std::abs(want) * 1e-9) converted = d;
            }
            if (!converted) {
                return {false, CellValue::from_error(ErrorCode::TypeError),
                        "The value cannot be stored exactly in " + col_unit.to_string() +
                        " (Decimal128 keeps 9 decimal places)"};
            }
            *dec = *converted;
            eff_unit = col_unit;
        }
        return {true, CellValue::from_decimal(*dec, eff_unit), ""};
    }

    // StrongType::Any: preserve "00123" and "1-2" faithfully as strings!
    if (auto d = IsoDate::parse(trimmed); d.has_value()) {
        return {true, CellValue::from_date(*d), ""};
    }
    auto u = ascii_upper(trimmed);
    if (u == "TRUE") return {true, CellValue::from_bool(true), ""};
    if (u == "FALSE") return {true, CellValue::from_bool(false), ""};

    std::string_view num_sv;
    std::optional<Unit> inline_unit;
    if (split_number_and_optional_unit(trimmed, num_sv, inline_unit) && !has_leading_zero_identifier(num_sv)) {
        Unit eff_unit = inline_unit.value_or(col_unit);
        if (num_sv.find('.') == std::string_view::npos) {
            int64_t val = 0;
            if (parse_strict_i64(num_sv, val)) {
                return {true, CellValue::from_int(val, eff_unit), ""};
            }
        }
        double dv = 0.0;
        if (parse_strict_f64(num_sv, dv)) {
            return {true, CellValue::from_double(dv, eff_unit), ""};
        }
    }

    // Preserve exact original text (including leading zeros / hyphens like "00123" or "1-2")
    return {true, CellValue::from_string(std::string(raw)), ""};
}

} // namespace aegis
