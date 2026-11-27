#pragma once

#include "core/types.hpp"

#include <condition_variable>
#include <cstdint>
#include <functional>
#include <future>
#include <mutex>
#include <queue>
#include <string>
#include <thread>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace aegis {

// Lightweight C++20 Thread Pool for Parallel DAG Wavefront Evaluation
class ThreadPool {
public:
    explicit ThreadPool(size_t num_threads = 0);
    ~ThreadPool();

    ThreadPool(const ThreadPool&) = delete;
    ThreadPool& operator=(const ThreadPool&) = delete;

    template <class F>
    auto enqueue(F&& fn) -> std::future<std::invoke_result_t<F>> {
        using R = std::invoke_result_t<F>;
        auto task = std::make_shared<std::packaged_task<R()>>(std::forward<F>(fn));
        std::future<R> fut = task->get_future();
        {
            std::lock_guard<std::mutex> lock(mu_);
            if (stopping_) {
                throw std::runtime_error("ThreadPool stopped");
            }
            tasks_.push([task]() { (*task)(); });
        }
        cv_.notify_one();
        return fut;
    }

    [[nodiscard]] size_t worker_count() const noexcept { return workers_.size(); }

private:
    std::vector<std::thread> workers_;
    std::queue<std::function<void()>> tasks_;
    std::mutex mu_;
    std::condition_variable cv_;
    bool stopping_ = false;
};

struct FullCellKey {
    std::string sheet;
    CellCoord coord{};

    bool operator==(const FullCellKey&) const noexcept = default;
    auto operator<=>(const FullCellKey&) const noexcept = default;

    [[nodiscard]] std::string label() const {
        return sheet + "!" + coord.to_a1();
    }
};

struct FullCellKeyHash {
    size_t operator()(const FullCellKey& k) const noexcept {
        size_t h1 = std::hash<std::string>{}(k.sheet);
        size_t h2 = CellCoordHash{}(k.coord);
        return h1 ^ (h2 + 0x9e3779b97f4a7c15ULL + (h1 << 6) + (h1 >> 2));
    }
};

struct RangeSub {
    std::string sheet;
    uint32_t col = 0;
    uint64_t r0 = 0;
    uint64_t r1 = 0;

    bool operator==(const RangeSub&) const noexcept = default;
};

struct SheetColKey {
    std::string sheet;
    uint32_t col = 0;

    bool operator==(const SheetColKey&) const noexcept = default;
};

struct SheetColKeyHash {
    size_t operator()(const SheetColKey& k) const noexcept {
        return std::hash<std::string>{}(k.sheet) ^ (static_cast<size_t>(k.col) * 0x9e3779b97f4a7c15ULL);
    }
};

struct RecalcPlan {
    std::vector<std::vector<FullCellKey>> levels; // Topological wavefronts safe to parallelize
    std::vector<FullCellKey> cycle_nodes;
    std::vector<std::vector<FullCellKey>> cycle_paths;
};

struct DagEdge {
    FullCellKey from; // precedent (provider)
    FullCellKey to;   // dependent (consumer)
    bool is_range = false;
    std::string range_label;
};

struct DagInspection {
    FullCellKey center;
    std::vector<FullCellKey> nodes;
    std::vector<DagEdge> edges;
    bool has_cycle = false;
    std::vector<FullCellKey> cycle_path;

    [[nodiscard]] std::string to_dot() const;
};

class DependencyGraph {
public:
    void set_formula_deps(
        const FullCellKey& cell,
        std::vector<FullCellKey> point_deps,
        std::vector<RangeSub> range_deps);

    void remove_formula(const FullCellKey& cell);
    void clear();

    [[nodiscard]] RecalcPlan collect_dirty_and_plan(const std::vector<FullCellKey>& changed_cells) const;

    // Evaluates dirty nodes level-by-level in parallel via ThreadPool.
    // Evaluator receives a wavefront cell and returns computed CellValue (must read thread-safely).
    // Applier writes the level's computed values before the next wavefront runs.
    void recalculate_parallel(
        const std::vector<FullCellKey>& changed_cells,
        const std::function<CellValue(const FullCellKey&)>& evaluator,
        const std::function<void(const FullCellKey&, const CellValue&)>& applier,
        ThreadPool& pool) const;

    [[nodiscard]] DagInspection inspect_node(const FullCellKey& center, int max_depth = 3) const;
    [[nodiscard]] size_t formula_node_count() const noexcept { return forward_point_.size(); }
    [[nodiscard]] size_t edge_count() const noexcept;

private:
    struct FormulaDeps {
        std::vector<FullCellKey> points;
        std::vector<RangeSub> ranges;
    };

    struct RangeDependent {
        uint64_t r0 = 0;
        uint64_t r1 = 0;
        FullCellKey dependent;
    };

    std::unordered_map<FullCellKey, FormulaDeps, FullCellKeyHash> forward_point_;
    std::unordered_map<FullCellKey, std::vector<FullCellKey>, FullCellKeyHash> point_dependents_;
    std::unordered_map<SheetColKey, std::vector<RangeDependent>, SheetColKeyHash> range_dependents_;

    void collect_direct_dependents(const FullCellKey& cell, std::vector<FullCellKey>& out) const;
};

} // namespace aegis
