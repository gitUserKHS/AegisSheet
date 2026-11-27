#pragma once
#include <string>
#include <vector>
#ifdef _WIN32
#include <windows.h>
#include <shellapi.h>
#endif

namespace aegis::cli {
inline std::vector<std::string> utf8_args(int argc, char** argv) {
    std::vector<std::string> out;
#ifdef _WIN32
    int n = 0;
    LPWSTR* wargs = CommandLineToArgvW(GetCommandLineW(), &n);
    if (wargs) {
        for (int i = 0; i < n; ++i) {
            int len = WideCharToMultiByte(CP_UTF8, 0, wargs[i], -1, nullptr, 0, nullptr, nullptr);
            std::string s(static_cast<size_t>(len), char{});
            if (len) {
                WideCharToMultiByte(CP_UTF8, 0, wargs[i], -1, s.data(), len, nullptr, nullptr);
                s.pop_back();
            }
            out.push_back(std::move(s));
        }
        LocalFree(wargs);
        return out;
    }
#endif
    for (int i = 0; i < argc; ++i)
        out.emplace_back(argv[i]);
    return out;
}

} // namespace aegis::cli
