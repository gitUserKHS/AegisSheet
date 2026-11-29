cmake_minimum_required(VERSION 3.20)
project(AegisSheet VERSION 1.0.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}")
set(CMAKE_RUNTIME_OUTPUT_DIRECTORY_RELEASE "${CMAKE_BINARY_DIR}")
set(CMAKE_RUNTIME_OUTPUT_DIRECTORY_DEBUG "${CMAKE_BINARY_DIR}")
set(CMAKE_RUNTIME_OUTPUT_DIRECTORY_RELWITHDEBINFO "${CMAKE_BINARY_DIR}")

option(AEGIS_ENABLE_ASAN "Build every target with AddressSanitizer (memory-safety test builds)" OFF)
option(AEGIS_BUILD_GUI "Build the Windows Direct2D desktop GUI executable (OFF = headless CLI/MCP/tests only)" ON)
set(AEGIS_FUZZ_ITERATIONS 400 CACHE STRING "Mutations per target when ctest runs the fuzz corpus")

if(MSVC)
    add_compile_options(/utf-8 /EHsc /W4 /DNOMINMAX /DWIN32_LEAN_AND_MEAN)
    # Keep the installed executables self-contained on Windows.
    set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
    # 8 MiB main-thread stack: headroom for the recursive formula / WHERE / JSON parsers on top of
    # their own depth limits (worker threads keep the 1 MiB default and stay within those limits)
    add_link_options(/STACK:8388608)
else()
    add_compile_options(-Wall -Wextra -Wpedantic)
endif()

if(AEGIS_ENABLE_ASAN)
    if(MSVC)
        # MSVC AddressSanitizer: needs full debug info and no incremental linking
        add_compile_options(/fsanitize=address /Zi)
        add_link_options(/INCREMENTAL:NO /DEBUG)
    else()
        add_compile_options(-fsanitize=address -fno-omit-frame-pointer -g)
        add_link_options(-fsanitize=address)
    endif()
    message(STATUS "AegisSheet: AddressSanitizer enabled")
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
    src/core/currency.cpp
    src/core/regex_lite.cpp
    src/core/schema_contract.cpp
    src/core/optimizer.cpp
    src/core/tidy_engine.cpp
    src/core/profiler.cpp
)
target_include_directories(aegis_core PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/src)
# The DAG recalculation uses a thread pool (std::thread needs -pthread on older glibc)
find_package(Threads REQUIRED)
target_link_libraries(aegis_core PUBLIC Threads::Threads)

# Enable AVX2 ONLY for simd_kernels.cpp; runtime CPUID guards dispatch safely. Other
# architectures (ARM64) build the same file without the flag and use the scalar kernels.
set(AEGIS_TARGET_ARCH "${CMAKE_CXX_COMPILER_ARCHITECTURE_ID}")
if(NOT AEGIS_TARGET_ARCH)
    set(AEGIS_TARGET_ARCH "${CMAKE_SYSTEM_PROCESSOR}")
endif()
string(TOLOWER "${AEGIS_TARGET_ARCH}" AEGIS_TARGET_ARCH_LC)
if(AEGIS_TARGET_ARCH_LC MATCHES "^(x64|x86|x86_64|amd64|i[3-6]86)$")
    if(MSVC)
        set_source_files_properties(src/core/simd_kernels.cpp PROPERTIES COMPILE_OPTIONS "/arch:AVX2")
    else()
        set_source_files_properties(src/core/simd_kernels.cpp PROPERTIES COMPILE_OPTIONS "-mavx2")
    endif()
else()
    message(STATUS "AegisSheet: ${AEGIS_TARGET_ARCH} target, AVX2 kernels disabled (scalar fallback)")
endif()

# ---------------------------------------------------------------------------
# 2. Security Layer Library (CNG AES-256-GCM, Safe I/O, WASM Sandbox, Gatekeeper)
# ---------------------------------------------------------------------------
set(AEGIS_SECURITY_PLATFORM_SOURCES)
if(WIN32)
    list(APPEND AEGIS_SECURITY_PLATFORM_SOURCES
        src/security/crypto_win32.cpp
        src/security/platform_io_win32.cpp
    )
else()
    list(APPEND AEGIS_SECURITY_PLATFORM_SOURCES
        src/security/crypto_posix.cpp
        src/security/platform_io_posix.cpp
    )
endif()

add_library(aegis_security STATIC
    src/security/crypto.cpp
    src/security/safe_io.cpp
    src/security/wasm_sandbox.cpp
    src/security/gatekeeper.cpp
    src/security/pii_scanner.cpp
    ${AEGIS_SECURITY_PLATFORM_SOURCES}
)
target_link_libraries(aegis_security PUBLIC aegis_core)
if(WIN32)
    target_link_libraries(aegis_security PUBLIC bcrypt advapi32)
else()
    # POSIX AES-256-GCM / PBKDF2 come from OpenSSL's libcrypto when it is installed (the system
    # library, like CNG on Windows). Without it encryption fails closed.
    option(AEGIS_USE_OPENSSL "Use OpenSSL libcrypto for encryption on POSIX when it is found" ON)
    if(AEGIS_USE_OPENSSL)
        find_package(OpenSSL COMPONENTS Crypto)
    endif()
    if(AEGIS_USE_OPENSSL AND OpenSSL_FOUND)
        target_compile_definitions(aegis_security PRIVATE AEGIS_HAVE_OPENSSL)
        target_link_libraries(aegis_security PUBLIC OpenSSL::Crypto)
        message(STATUS "AegisSheet: encryption via OpenSSL ${OPENSSL_VERSION}")
    else()
        message(STATUS "AegisSheet: no OpenSSL libcrypto - encryption is disabled (fail-closed)")
    endif()
endif()

# ---------------------------------------------------------------------------
# 3. MCP Server Library (JSON-RPC 2.0 over stdio + Platform IPC)
# ---------------------------------------------------------------------------
set(AEGIS_MCP_PLATFORM_SOURCES)
if(WIN32)
    list(APPEND AEGIS_MCP_PLATFORM_SOURCES src/mcp/ipc_win32.cpp)
else()
    list(APPEND AEGIS_MCP_PLATFORM_SOURCES src/mcp/ipc_posix.cpp)
endif()

add_library(aegis_mcp STATIC
    src/mcp/json.cpp
    src/mcp/mcp_server.cpp
    src/mcp/aegis_file.cpp
    src/io/xlsx.cpp
    src/io/jsonl.cpp
    ${AEGIS_MCP_PLATFORM_SOURCES}
)
target_link_libraries(aegis_mcp PUBLIC aegis_security)
if(WIN32)
    target_link_libraries(aegis_mcp PUBLIC advapi32)
endif()

# ---------------------------------------------------------------------------
# 4. Executables: Tests, CLI Benchmark, Standalone MCP Server, Optional Direct2D GUI
# ---------------------------------------------------------------------------
add_executable(aegis_tests tests/test_main.cpp)
target_link_libraries(aegis_tests PRIVATE aegis_mcp)

# Deterministic mutation fuzzer for the hand-written parsers and the WASM interpreter
add_executable(aegis_fuzz tests/fuzz/fuzz_main.cpp)
target_link_libraries(aegis_fuzz PRIVATE aegis_mcp)

add_executable(aegis_cli src/cli/cli_main.cpp)
target_link_libraries(aegis_cli PRIVATE aegis_mcp)
if(WIN32)
    target_link_libraries(aegis_cli PRIVATE shell32)
endif()

add_executable(aegis_mcp_server src/cli/mcp_main.cpp)
target_link_libraries(aegis_mcp_server PRIVATE aegis_mcp)
if(WIN32)
    target_link_libraries(aegis_mcp_server PRIVATE shell32)
endif()

if(WIN32 AND AEGIS_BUILD_GUI)
    add_executable(aegis_gui WIN32
        src/gui/gui_main.cpp
        src/gui/dialogs.cpp
        src/gui/aegis_gui.rc
        src/gui/aegis_gui.manifest
    )
    target_link_libraries(aegis_gui PRIVATE aegis_mcp d2d1 dwrite bcrypt advapi32 user32 gdi32 shell32 comdlg32 comctl32 imm32)

    set(AEGIS_DEPLOY_DIR "C:/AegisSheet" CACHE PATH "Automatic deployment directory (empty to disable)")
    install(TARGETS aegis_gui aegis_cli aegis_mcp_server
        RUNTIME DESTINATION . COMPONENT AegisRuntime)
    install(FILES AegisSheet.bat README.md LICENSE DESTINATION . COMPONENT AegisRuntime)

    # Sanitizer builds are for testing only: never deploy them over the installed copy
    if(NOT AEGIS_DEPLOY_DIR STREQUAL "" AND NOT AEGIS_ENABLE_ASAN)
        add_custom_target(aegis_deploy ALL
            COMMAND "${CMAKE_COMMAND}" --install "${CMAKE_BINARY_DIR}"
                    --config "$<CONFIG>" --component AegisRuntime --prefix "${AEGIS_DEPLOY_DIR}"
            DEPENDS aegis_gui aegis_cli aegis_mcp_server aegis_tests aegis_fuzz
            COMMENT "Updating AegisSheet in ${AEGIS_DEPLOY_DIR}"
            VERBATIM)
    endif()
endif()

enable_testing()
add_test(NAME AegisSheetAllTests COMMAND aegis_tests)
add_test(NAME AegisSheetFuzzCorpus COMMAND aegis_fuzz --iterations ${AEGIS_FUZZ_ITERATIONS} --seed 1)
