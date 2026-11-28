#include "core/currency.hpp"

#include <algorithm>
#include <tuple>

namespace aegis {

namespace {

auto rate_key(const FxRate& r) {
    return std::tuple{static_cast<uint16_t>(r.base), static_cast<uint16_t>(r.quote), r.date.to_days()};
}

std::string_view next_token(std::string_view& s) {
    size_t i = 0;
    while (i < s.size() && (s[i] == ' ' || s[i] == '\t' || s[i] == ',')) ++i;
    size_t j = i;
    while (j < s.size() && s[j] != ' ' && s[j] != '\t' && s[j] != ',') ++j;
    std::string_view tok = s.substr(i, j - i);
    s.remove_prefix(j);
    return tok;
}

} // namespace

bool ExchangeRateTable::set_rate(const FxRate& r, std::string& out_error) {
    if (r.base == CurrencyCode::None || r.quote == CurrencyCode::None) {
        out_error = "Exchange rate needs two ISO 4217 currency codes";
        return false;
    }
    if (r.base == r.quote) {
        out_error = "Exchange rate currencies must differ";
        return false;
    }
    if (r.rate.neg || r.rate.is_zero()) {
        out_error = "Exchange rate must be positive";
        return false;
    }
    for (const auto& e : rates_) {
        if (e.base == r.quote && e.quote == r.base && e.date == r.date) {
            out_error = "An inverse quote " + std::string(to_string(e.base)) + "/" + std::string(to_string(e.quote)) +
                        " already exists for " + r.date.to_string();
            return false;
        }
    }
    auto it = std::lower_bound(rates_.begin(), rates_.end(), r,
                               [](const FxRate& a, const FxRate& b) { return rate_key(a) < rate_key(b); });
    if (it != rates_.end() && rate_key(*it) == rate_key(r)) {
        it->rate = r.rate;
    } else {
        rates_.insert(it, r);
    }
    return true;
}

bool ExchangeRateTable::remove_rate(IsoDate date, CurrencyCode base, CurrencyCode quote) {
    const auto before = rates_.size();
    std::erase_if(rates_, [&](const FxRate& e) { return e.date == date && e.base == base && e.quote == quote; });
    return rates_.size() != before;
}

std::optional<ExchangeRateTable::Leg> ExchangeRateTable::find_leg(
    CurrencyCode from, CurrencyCode to, std::optional<IsoDate> on) const {
    std::optional<Leg> best;
    auto consider = [&](const FxRate& e, bool inverse) {
        if (on && e.date > *on) return;
        if (!best || e.date > best->date || (e.date == best->date && !inverse)) best = Leg{e.rate, inverse, e.date};
    };
    for (const auto& e : rates_) {
        if (e.base == from && e.quote == to) consider(e, false);
        else if (e.base == to && e.quote == from) consider(e, true);
    }
    return best;
}

std::optional<ExchangeRateTable::Conversion> ExchangeRateTable::convert(
    const Decimal128& amount, CurrencyCode from, CurrencyCode to, std::optional<IsoDate> on, std::string* why) const {
    if (from == CurrencyCode::None || to == CurrencyCode::None) {
        if (why) *why = "Unknown currency";
        return std::nullopt;
    }
    if (from == to) return Conversion{amount, on.value_or(valuation_date.value_or(IsoDate{})), std::string(to_string(from))};
    if (!on) on = valuation_date;

    auto apply = [](const Decimal128& v, const Leg& leg) -> std::optional<Decimal128> {
        try {
            if (leg.inverse) return v.checked_div(leg.rate);
            return v * leg.rate;
        } catch (...) {
            return std::nullopt;
        }
    };
    auto label = [](CurrencyCode a, CurrencyCode b, bool inverse) {
        return std::string(to_string(a)) + (inverse ? "<-" : "->") + std::string(to_string(b));
    };

    if (auto leg = find_leg(from, to, on)) {
        auto out = apply(amount, *leg);
        if (!out) {
            if (why) *why = "Decimal128 overflow during conversion";
            return std::nullopt;
        }
        return Conversion{*out, leg->date, label(from, to, leg->inverse)};
    }

    // Bridge through one intermediate currency (e.g. EUR -> USD -> KRW). Candidates are
    // tried in code order so the result never depends on insertion order.
    std::vector<CurrencyCode> pivots;
    for (const auto& e : rates_) {
        for (CurrencyCode c : {e.base, e.quote})
            if (c != from && c != to) pivots.push_back(c);
    }
    std::sort(pivots.begin(), pivots.end());
    pivots.erase(std::unique(pivots.begin(), pivots.end()), pivots.end());
    for (CurrencyCode p : pivots) {
        auto l1 = find_leg(from, p, on);
        if (!l1) continue;
        auto l2 = find_leg(p, to, on);
        if (!l2) continue;
        auto mid = apply(amount, *l1);
        if (!mid) continue;
        auto out = apply(*mid, *l2);
        if (!out) continue;
        return Conversion{*out, std::min(l1->date, l2->date),
                          std::string(to_string(from)) + "->" + std::string(to_string(p)) + "->" + std::string(to_string(to))};
    }
    if (why) {
        *why = "No exchange rate " + std::string(to_string(from)) + "/" + std::string(to_string(to));
        if (on) *why += " on or before " + on->to_string();
    }
    return std::nullopt;
}

std::string ExchangeRateTable::to_text() const {
    std::string out;
    if (valuation_date) out += "기준일 " + valuation_date->to_string() + "\n";
    for (const auto& r : rates_) {
        out += r.date.to_string() + " " + std::string(to_string(r.base)) + " " + std::string(to_string(r.quote)) + " " +
               r.rate.to_string() + "\n";
    }
    return out;
}

std::optional<ExchangeRateTable> ExchangeRateTable::parse_text(std::string_view text, std::string& out_error) {
    ExchangeRateTable t;
    size_t line_no = 0;
    while (!text.empty()) {
        size_t nl = text.find('\n');
        std::string_view line = trim_sv(text.substr(0, nl));
        text = nl == std::string_view::npos ? std::string_view{} : text.substr(nl + 1);
        ++line_no;
        if (line.empty() || line.front() == '#') continue;
        auto fail = [&](const std::string& msg) {
            out_error = std::to_string(line_no) + "행: " + msg;
            return std::nullopt;
        };
        std::string_view rest = line;
        std::string_view first = next_token(rest);
        const std::string lower = ascii_lower(first);
        if (first == "기준일" || lower == "valuation" || lower == "base") {
            auto d = IsoDate::parse(next_token(rest));
            if (!d || !trim_sv(rest).empty()) return fail("기준일은 '기준일 YYYY-MM-DD' 형식이어야 합니다");
            t.valuation_date = *d;
            continue;
        }
        auto d = IsoDate::parse(first);
        auto base = parse_currency(next_token(rest));
        auto quote = parse_currency(next_token(rest));
        auto rate = Decimal128::parse(next_token(rest));
        if (!d || !base || !quote || !rate || !trim_sv(rest).empty())
            return fail("'YYYY-MM-DD 기준통화 상대통화 환율' 형식이어야 합니다 (예: 2026-01-31 USD KRW 1350.25)");
        std::string err;
        if (!t.set_rate(FxRate{*d, *base, *quote, *rate}, err)) return fail(err);
    }
    return t;
}

} // namespace aegis
