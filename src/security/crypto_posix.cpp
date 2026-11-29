#include "security/platform_crypto.hpp"
#include "core/versioning.hpp"

#include <fstream>

namespace aegis::security {

bool platform_crypto_available() noexcept { return false; }

void secure_zero_memory(void* ptr, size_t len) noexcept {
    if (!ptr || len == 0) return;
    volatile uint8_t* p = static_cast<volatile uint8_t*>(ptr);
    while (len--) *p++ = 0;
}

std::string sha256_hex(std::span<const uint8_t> data) {
    return core_sha256_hex(std::string_view(reinterpret_cast<const char*>(data.data()), data.size()));
}

std::string sha256_hex(std::string_view text) {
    return core_sha256_hex(text);
}

bool random_bytes(std::span<uint8_t> out) {
    if (out.empty()) return true;
    std::ifstream urandom("/dev/urandom", std::ios::binary);
    if (!urandom) return false;
    return static_cast<bool>(urandom.read(reinterpret_cast<char*>(out.data()), static_cast<std::streamsize>(out.size())));
}

// Fail-closed until a platform crypto backend (CommonCrypto on macOS / OpenSSL or libsodium on Linux) is linked.
std::optional<std::array<uint8_t, 32>> derive_key_pbkdf2(
    std::string_view /*passphrase*/,
    std::span<const uint8_t> /*salt*/,
    uint32_t /*iterations*/) {
    return std::nullopt;
}

std::optional<EncryptedCellBlob> aes256_gcm_encrypt(
    std::span<const uint8_t, 32> /*key*/,
    std::span<const uint8_t> /*plaintext*/,
    std::span<const uint8_t> /*aad*/) {
    return std::nullopt;
}

std::optional<std::vector<uint8_t>> aes256_gcm_decrypt(
    std::span<const uint8_t, 32> /*key*/,
    const EncryptedCellBlob& /*blob*/,
    std::span<const uint8_t> /*aad*/) {
    return std::nullopt;
}

} // namespace aegis::security
