cmake_minimum_required(VERSION 3.20)
project(AegisSheet VERSION 1.0.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}")
set(CMAKE_RUNTIME_OUTPUT_DIRECTORY_RELEASE "${CMAKE_BINARY_DIR}")
set(CMAKE_RUNTIME_OUTPUT_DIRECTORY_DEBUG "${CMAKE_BINARY_DIR}")
set(CMAKE_RUNTIME_OUTPUT_DIRECTORY_RELWITHDEBINFO "${CMAKE_BINARY_DIR}")

if(MSVC)
    add_compile_options(/utf-8 /EHsc /W4 /DNOMINMAX /DWIN32_LEAN_AND_MEAN)
else()
    add_compile_options(-Wall -Wextra -Wpedantic)
endif()

# ---------------------------------------------------------------------------
# 1. Core Engine Library (Pure C++20)
# ---------------------------------------------------------------------------
add_library(aegis_core STATIC
    src/core/types.cpp
    src/core/simd_kernels.cpp
    src/core/storage.cpp
    src/core/formula.cpp
    src/core/dag.cpp
    src/core/versioning.cpp
    src/core/sql_engine.cpp
    src/core/workbook.cpp
)
target_include_directories(aegis_core PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/src)

# Enable AVX2 ONLY for simd_kernels.cpp; runtime CPUID guards dispatch safely.
if(MSVC)
    set_source_files_properties(src/core/simd_kernels.cpp PROPERTIES COMPILE_OPTIONS "/arch:AVX2")
else()
    set_source_files_properties(src/core/simd_kernels.cpp PROPERTIES COMPILE_OPTIONS "-mavx2")
endif()

# ---------------------------------------------------------------------------
# 2. Security Layer Library (CNG AES-256-GCM, Safe I/O, WASM Sandbox, Gatekeeper)
# ---------------------------------------------------------------------------
add_library(aegis_security STATIC
    src/security/crypto.cpp
    src/security/safe_io.cpp
    src/security/wasm_sandbox.cpp
    src/security/gatekeeper.cpp
)
target_link_libraries(aegis_security PUBLIC aegis_core)
if(WIN32)
    target_link_libraries(aegis_security PUBLIC bcrypt advapi32)
endif()

# ---------------------------------------------------------------------------
# 3. MCP Server Library (JSON-RPC 2.0 over stdio + Named Pipe DACL)
# ---------------------------------------------------------------------------
add_library(aegis_mcp STATIC
    src/mcp/json.cpp
    src/mcp/mcp_server.cpp
    src/mcp/aegis_file.cpp
    src/io/xlsx.cpp
)
target_link_libraries(aegis_mcp PUBLIC aegis_security)
if(WIN32)
    target_link_libraries(aegis_mcp PUBLIC advapi32)
endif()

# ---------------------------------------------------------------------------
# 4. Executables: Tests, CLI Benchmark, Standalone MCP Server, Direct2D GUI
# ---------------------------------------------------------------------------
add_executable(aegis_tests tests/test_main.cpp)
target_link_libraries(aegis_tests PRIVATE aegis_mcp)

add_executable(aegis_cli src/cli/cli_main.cpp)
target_link_libraries(aegis_cli PRIVATE aegis_mcp)
if(WIN32)
    target_link_libraries(aegis_cli PRIVATE shell32)
endif()

add_executable(aegis_mcp_server src/cli/mcp_main.cpp)
target_link_libraries(aegis_mcp_server PRIVATE aegis_mcp)

if(WIN32)
    add_executable(aegis_gui WIN32 src/gui/gui_main.cpp src/gui/dialogs.cpp)
    target_link_libraries(aegis_gui PRIVATE aegis_mcp d2d1 dwrite bcrypt advapi32 user32 gdi32 shell32 comdlg32)
endif()

enable_testing()
add_test(NAME AegisSheetAllTests COMMAND aegis_tests)
