#pragma once

#include "core/storage.hpp"

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace aegis::security {

// Platform-abstracted cryptographic & memory-scrubbing primitives.
// Implemented by crypto_win32.cpp (Windows CNG / bcrypt.lib) on Windows
// and crypto_posix.cpp on POSIX targets.
void secure_zero_memory(void* ptr, size_t len) noexcept;

// False where no AES-256-GCM / PBKDF2 backend is built in (POSIX today): key creation and every
// encrypt/decrypt call then fail closed instead of falling back to anything weaker.
[[nodiscard]] bool platform_crypto_available() noexcept;

[[nodiscard]] std::string sha256_hex(std::span<const uint8_t> data);
[[nodiscard]] std::string sha256_hex(std::string_view text);
bool random_bytes(std::span<uint8_t> out);

[[nodiscard]] std::optional<std::array<uint8_t, 32>> derive_key_pbkdf2(
    std::string_view passphrase,
    std::span<const uint8_t> salt,
    uint32_t iterations = 100'000);

[[nodiscard]] std::optional<EncryptedCellBlob> aes256_gcm_encrypt(
    std::span<const uint8_t, 32> key,
    std::span<const uint8_t> plaintext,
    std::span<const uint8_t> aad = {});

[[nodiscard]] std::optional<std::vector<uint8_t>> aes256_gcm_decrypt(
    std::span<const uint8_t, 32> key,
    const EncryptedCellBlob& blob,
    std::span<const uint8_t> aad = {});

} // namespace aegis::security
