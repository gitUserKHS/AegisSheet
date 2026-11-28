#pragma once

#include "core/types.hpp"

#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace aegis {

// One quoted exchange rate: 1 unit of `base` = `rate` units of `quote` on `date`.
struct FxRate {
    IsoDate date{};
    CurrencyCode base = CurrencyCode::None;
    CurrencyCode quote = CurrencyCode::None;
    Decimal128 rate{};

    bool operator==(const FxRate&) const = default;
};

// Workbook-level exchange rate table. Conversions run entirely in Decimal128:
// a direct quote multiplies, an inverse quote divides (never 1/rate, which would
// lose digits), and a missing pair may be bridged through one shared currency.
class ExchangeRateTable {
public:
    // Valuation date (기준일) used when a conversion names no date; nullopt = latest quote.
    std::optional<IsoDate> valuation_date;

    // Adds or replaces the quote for (date, base, quote). Rejects non-positive rates,
    // identical currencies and an existing inverse quote on the same date.
    bool set_rate(const FxRate& r, std::string& out_error);
    bool remove_rate(IsoDate date, CurrencyCode base, CurrencyCode quote);
    void clear() { rates_.clear(); valuation_date.reset(); }

    [[nodiscard]] const std::vector<FxRate>& rates() const noexcept { return rates_; }
    [[nodiscard]] bool empty() const noexcept { return rates_.empty(); }

    struct Conversion {
        Decimal128 amount{};
        IsoDate rate_date{}; // date of the (oldest) quote used
        std::string path;    // "USD->KRW", "KRW<-USD" (inverse) or "EUR->USD->KRW"
    };
    // `on` = conversion date; falls back to valuation_date, then to the latest quote.
    // Only quotes dated on or before the effective date are used.
    [[nodiscard]] std::optional<Conversion> convert(
        const Decimal128& amount, CurrencyCode from, CurrencyCode to,
        std::optional<IsoDate> on = std::nullopt, std::string* why = nullptr) const;

    // Text form edited in the GUI, one entry per line:
    //   기준일 2026-01-31          (or "valuation 2026-01-31")
    //   2026-01-31 USD KRW 1350.25
    // Blank lines and lines starting with '#' are ignored.
    [[nodiscard]] std::string to_text() const;
    static std::optional<ExchangeRateTable> parse_text(std::string_view text, std::string& out_error);

    bool operator==(const ExchangeRateTable&) const = default;

private:
    std::vector<FxRate> rates_; // sorted by (base, quote, date)

    struct Leg {
        Decimal128 rate{};
        bool inverse = false;
        IsoDate date{};
    };
    [[nodiscard]] std::optional<Leg> find_leg(CurrencyCode from, CurrencyCode to, std::optional<IsoDate> on) const;
};

} // namespace aegis
