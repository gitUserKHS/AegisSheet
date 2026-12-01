#pragma once

#include "core/types.hpp"

#include <cstddef>
#include <cstdint>
#include <deque>
#include <functional>
#include <iterator>
#include <map>
#include <string>
#include <unordered_map>
#include <utility>
#include <vector>

namespace aegis {

// Cell formatting of one sheet: CellCoord -> CellStyle.
//
// A hash map entry per cell made a 540,000-row Excel export (eight columns formatted top to bottom)
// cost about 390 MB. Here every distinct style is stored once, and each column keeps runs of
// consecutive rows that share a style, so a formatted column is a handful of runs whatever its
// length. Lookups are O(log runs in the column).
//
// The interface follows the parts of std::unordered_map the code base uses. Elements are read as
// (CellCoord, const CellStyle&) pairs; a style is changed with set() / edit(), not through a
// reference, because a single cell's style lives in a shared run.
class StyleMap {
    struct Run {
        uint64_t last = 0; // last row of the run (the map key is the first row)
        uint32_t id = 0;   // index into pool_
    };
    using Runs = std::map<uint64_t, Run>;
    using Cols = std::map<uint32_t, Runs>;

public:
    using value_type = std::pair<CellCoord, const CellStyle&>;

    class const_iterator {
    public:
        using iterator_category = std::forward_iterator_tag;
        using value_type = StyleMap::value_type;
        using difference_type = std::ptrdiff_t;
        using pointer = void;
        using reference = value_type;

        const_iterator() = default;
        value_type operator*() const { return {CellCoord{row_, col_->first}, owner_->pool_[run_->second.id]}; }
        // it->first / it->second, as with a map iterator
        struct Arrow {
            value_type v;
            const value_type* operator->() const { return &v; }
        };
        Arrow operator->() const { return Arrow{**this}; }
        const_iterator& operator++();
        const_iterator operator++(int) {
            auto t = *this;
            ++*this;
            return t;
        }
        bool operator==(const const_iterator& o) const noexcept;

    private:
        friend class StyleMap;
        const StyleMap* owner_ = nullptr;
        Cols::const_iterator col_{};
        Runs::const_iterator run_{};
        uint64_t row_ = 0;
        void settle(); // moves past empty columns
    };
    using iterator = const_iterator;

    StyleMap() = default;

    [[nodiscard]] size_t size() const noexcept { return count_; }
    [[nodiscard]] bool empty() const noexcept { return count_ == 0; }
    void clear() noexcept;
    void reserve(size_t) noexcept {} // nothing to reserve: kept for call sites written for a hash map

    [[nodiscard]] const CellStyle* get(CellCoord c) const noexcept;
    [[nodiscard]] size_t count(CellCoord c) const noexcept { return get(c) ? 1 : 0; }
    [[nodiscard]] bool contains(CellCoord c) const noexcept { return get(c) != nullptr; }
    // Throws std::out_of_range when the cell has no style
    [[nodiscard]] const CellStyle& at(CellCoord c) const;
    [[nodiscard]] const_iterator find(CellCoord c) const;

    void set(CellCoord c, const CellStyle& st);
    // Inserts only when the cell has no style yet; returns whether it did
    bool emplace(CellCoord c, const CellStyle& st);
    // Changes a cell's style: fn receives the current style (a default one when there is none)
    void edit(CellCoord c, const std::function<void(CellStyle&)>& fn);
    size_t erase(CellCoord c);
    // Removes every styled cell for which pred(coord, style) is true; returns how many
    size_t erase_if(const std::function<bool(CellCoord, const CellStyle&)>& pred);

    [[nodiscard]] const_iterator begin() const;
    [[nodiscard]] const_iterator end() const;

    // Same cells with equal styles (how the runs are split does not matter)
    bool operator==(const StyleMap& o) const;

    // Stored runs and distinct styles (for memory estimates)
    [[nodiscard]] size_t run_count() const noexcept;
    [[nodiscard]] size_t distinct_styles() const noexcept { return pool_.size(); }

private:
    uint32_t intern(const CellStyle& st);
    void put(CellCoord c, uint32_t id);
    // The run of column runs that contains row, or runs.end()
    static Runs::iterator containing(Runs& runs, uint64_t row);
    static Runs::const_iterator containing(const Runs& runs, uint64_t row);

    Cols cols_;
    std::deque<CellStyle> pool_; // a deque keeps references valid while styles are added
    std::unordered_map<std::string, uint32_t> ids_;
    std::vector<uint32_t> recent_; // last interned ids, compared before a key is built
    size_t count_ = 0;
};

} // namespace aegis
