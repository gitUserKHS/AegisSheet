#pragma once
#include "core/workbook.hpp"
#include <algorithm>
#include <charconv>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <optional>
#include <string>

namespace aegis {
struct FillCell {
    CellCoord origin;
    std::string raw, value;
    bool formula = false;
    CellStyle style;
};
enum class FillMode { Automatic, Alternate, Series, Copy, Formats, WithoutFormats };

inline int64_t cycle_index(int64_t n, int64_t size) { return (n % size + size) % size; }

inline std::string fill_value(const std::vector<FillCell>& seeds, int64_t n, CellCoord dest, FillMode mode) {
    const auto& source = seeds[cycle_index(n, seeds.size())];
    if (source.formula)
        return offset_formula(source.raw, static_cast<int64_t>(dest.row) - static_cast<int64_t>(source.origin.row),
                              static_cast<int64_t>(dest.col) - source.origin.col);
    if (mode == FillMode::Copy || seeds.front().raw.empty()) return source.raw;
    const auto& first = seeds.front().raw;
    auto number = [](const std::string& s) -> std::optional<double> {
        // "00101" is a zero-padded code, not the number 101: let the digit-run branch keep its width
        if (s.size() > 1 && s[0] == '0' && s[1] >= '0' && s[1] <= '9') return {};
        double value{};
        auto [end, error] = std::from_chars(s.data(), s.data() + s.size(), value);
        if (error == std::errc{} && end == s.data() + s.size() && std::isfinite(value)) return value;
        return {};
    };
    auto numeric = number(first);
    bool single_numeric = seeds.size() == 1 && numeric.has_value();
    if ((mode == FillMode::Alternate && !single_numeric) ||
        (single_numeric && mode != FillMode::Series && mode != FillMode::Alternate))
        return source.raw;
    const auto& last = seeds.back().raw;
    int64_t distance = static_cast<int64_t>(seeds.size()) - 1;
    if (numeric) {
        auto end = number(last);
        if (!end) return source.raw;
        double step = distance ? (*end - *numeric) / distance : 1;
        auto result = *numeric + n * step;
        return std::isfinite(result) ? format_double_roundtrip(result) : source.raw;
    }
    // Decimal with a unit suffix: "1.5 kg", "3.0 kg" -> "4.5 kg" (integers with units use the digit-run branch)
    struct DecimalUnit {
        double value;
        int places;
        std::string suffix;
    };
    auto decimal_unit = [](const std::string& s) -> std::optional<DecimalUnit> {
        size_t i = s.starts_with('-') ? 1 : 0;
        const size_t int_start = i;
        while (i < s.size() && s[i] >= '0' && s[i] <= '9') ++i;
        if (i == int_start || i >= s.size() || s[i] != '.') return {};
        const size_t frac_start = ++i;
        while (i < s.size() && s[i] >= '0' && s[i] <= '9') ++i;
        if (i == frac_start || i == s.size()) return {};
        auto suffix = s.substr(i);
        if (suffix.find_first_of("0123456789") != std::string::npos) return {};
        double value{};
        auto [end, ec] = std::from_chars(s.data(), s.data() + i, value);
        if (ec != std::errc{} || end != s.data() + i || !std::isfinite(value)) return {};
        return DecimalUnit{value, static_cast<int>(i - frac_start), std::move(suffix)};
    };
    if (auto a = decimal_unit(first)) {
        auto b = decimal_unit(last);
        if (!b || b->suffix != a->suffix) return source.raw;
        double step = distance ? (b->value - a->value) / distance : 1;
        double result = a->value + n * step;
        if (!std::isfinite(result) || std::abs(result) > 1e15) return source.raw;
        char buf[64];
        std::snprintf(buf, sizeof(buf), "%.*f", std::clamp(std::max(a->places, b->places), 1, 10), result);
        std::string text = buf;
        if (text.starts_with("-") && text.find_first_not_of("-0.") == std::string::npos) text.erase(0, 1); // "-0.0"
        return text + a->suffix;
    }
    if (auto date = IsoDate::parse(first)) {
        auto end = IsoDate::parse(last);
        if (!end) return source.raw;
        using namespace std::chrono;
        auto month_length = [](IsoDate d) {
            return unsigned(year_month_day_last{year{d.year}, month_day_last{month{d.month}}}.day());
        };
        auto month_step = (end->year - date->year) * 12 + end->month - date->month;
        bool month_end = date->day == month_length(*date) && end->day == month_length(*end);
        if (distance && month_step && month_step % distance == 0 &&
            (end->day == std::min<unsigned>(date->day, month_length(*end)) || month_end)) {
            auto index = date->year * 12LL + date->month - 1 + n * (month_step / distance);
            if (index < 12 || index > 119999) return source.raw;
            IsoDate result{int(index / 12), uint8_t(index % 12 + 1), 1};
            result.day =
                uint8_t(month_end ? month_length(result) : std::min<unsigned>(date->day, month_length(result)));
            return result.to_string();
        }
        auto days = distance ? (end->to_days() - date->to_days()) / distance : 1;
        return IsoDate::from_days(date->to_days() + n * days).to_string();
    }
    static const std::vector<std::vector<std::string>> cycles{
        {"월", "화", "수", "목", "금", "토", "일"},
        {"월요일", "화요일", "수요일", "목요일", "금요일", "토요일", "일요일"},
        {"1월", "2월", "3월", "4월", "5월", "6월", "7월", "8월", "9월", "10월", "11월", "12월"}};
    for (const auto& cycle : cycles) {
        auto it = std::find(cycle.begin(), cycle.end(), first);
        if (it == cycle.end()) continue;
        int64_t step = 1;
        if (distance) {
            auto second = std::find(cycle.begin(), cycle.end(), seeds[1].raw);
            if (second == cycle.end()) return source.raw;
            step = second - it;
        }
        return cycle[cycle_index((it - cycle.begin()) + n * step, cycle.size())];
    }
    auto quarter_index = [](std::string_view text) -> std::optional<int64_t> {
        auto separator = text.find("년 ");
        if (separator == std::string_view::npos || !text.ends_with("분기")) return {};
        auto q = separator + std::string_view("년 ").size();
        if (q + 1 + std::string_view("분기").size() != text.size() || text[q] < '1' || text[q] > '4') return {};
        int year{};
        auto [end, ec] = std::from_chars(text.data(), text.data() + separator, year);
        if (ec != std::errc{} || end != text.data() + separator || year < 1 || year > 9999) return {};
        return year * 4 + text[q] - '1';
    };
    if (auto start = quarter_index(first)) {
        auto end = quarter_index(last);
        if (!end) return source.raw;
        auto index = *start + n * (distance ? (*end - *start) / distance : 1);
        if (index < 4 || index > 39999) return source.raw;
        return std::to_string(index / 4) + "년 " + std::to_string(index % 4 + 1) + "분기";
    }
    auto end = first.find_last_of("0123456789");
    if (end == std::string::npos) return source.raw;
    auto start = first.find_last_not_of("0123456789", end) + 1;
    auto prefix = first.substr(0, start), suffix = first.substr(end + 1);
    auto digits = [&](const std::string& s) -> std::optional<int64_t> {
        if (!s.starts_with(prefix) || !s.ends_with(suffix) || s.size() <= prefix.size() + suffix.size()) return {};
        int64_t v{};
        auto stop = s.data() + s.size() - suffix.size();
        auto [p, ec] = std::from_chars(s.data() + start, stop, v);
        if (ec != std::errc{} || p != stop || v > 1000000000000LL) return {};
        return v;
    };
    auto a = digits(first), b = digits(last);
    if (!a || !b) return source.raw;
    auto step = distance ? (*b - *a) / distance : 1;
    auto value = std::to_string(*a + n * step);
    if (first[start] == '0' && value[0] != '-' && value.size() < end - start + 1)
        value.insert(0, end - start + 1 - value.size(), '0');
    return prefix + value + suffix;
}
} // namespace aegis
