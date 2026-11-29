#include "security/platform_crypto.hpp"
#include "core/versioning.hpp"

#include <fstream>

// POSIX cryptography. With OpenSSL's libcrypto (found by CMake, AEGIS_HAVE_OPENSSL) this is the
// same AES-256-GCM (12-byte nonce, 16-byte tag) and PBKDF2-HMAC-SHA256 as the Windows CNG
// backend, so files move between platforms. Without it every key and cipher operation fails
// closed: nothing is ever stored in plaintext instead.
#ifdef AEGIS_HAVE_OPENSSL
#include <openssl/crypto.h>
#include <openssl/evp.h>
#include <openssl/rand.h>
#endif

namespace aegis::security {

#ifdef AEGIS_HAVE_OPENSSL
bool platform_crypto_available() noexcept { return true; }

void secure_zero_memory(void* ptr, size_t len) noexcept {
    if (ptr && len > 0) OPENSSL_cleanse(ptr, len);
}
#else
bool platform_crypto_available() noexcept { return false; }

void secure_zero_memory(void* ptr, size_t len) noexcept {
    if (!ptr || len == 0) return;
    volatile uint8_t* p = static_cast<volatile uint8_t*>(ptr);
    while (len--) *p++ = 0;
}
#endif

std::string sha256_hex(std::span<const uint8_t> data) {
    return core_sha256_hex(std::string_view(reinterpret_cast<const char*>(data.data()), data.size()));
}

std::string sha256_hex(std::string_view text) {
    return core_sha256_hex(text);
}

bool random_bytes(std::span<uint8_t> out) {
    if (out.empty()) return true;
#ifdef AEGIS_HAVE_OPENSSL
    if (out.size() <= 0x7FFFFFFF && RAND_bytes(out.data(), static_cast<int>(out.size())) == 1) return true;
#endif
    std::ifstream urandom("/dev/urandom", std::ios::binary);
    if (!urandom) return false;
    return static_cast<bool>(urandom.read(reinterpret_cast<char*>(out.data()), static_cast<std::streamsize>(out.size())));
}

#ifdef AEGIS_HAVE_OPENSSL
namespace {
struct CipherCtx {
    EVP_CIPHER_CTX* ctx = EVP_CIPHER_CTX_new();
    ~CipherCtx() {
        if (ctx) EVP_CIPHER_CTX_free(ctx);
    }
};
constexpr size_t kMaxCipherInput = 0x7FFFFFFF; // EVP lengths are int
} // namespace

std::optional<std::array<uint8_t, 32>> derive_key_pbkdf2(
    std::string_view passphrase,
    std::span<const uint8_t> salt,
    uint32_t iterations) {
    if (iterations == 0 || iterations > 0x7FFFFFFF || passphrase.size() > kMaxCipherInput || salt.size() > kMaxCipherInput)
        return std::nullopt;
    std::array<uint8_t, 32> key{};
    if (PKCS5_PBKDF2_HMAC(passphrase.data(), static_cast<int>(passphrase.size()), salt.data(), static_cast<int>(salt.size()),
                          static_cast<int>(iterations), EVP_sha256(), static_cast<int>(key.size()), key.data()) != 1) {
        secure_zero_memory(key.data(), key.size());
        return std::nullopt;
    }
    return key;
}

std::optional<EncryptedCellBlob> aes256_gcm_encrypt(
    std::span<const uint8_t, 32> key,
    std::span<const uint8_t> plaintext,
    std::span<const uint8_t> aad) {
    if (plaintext.size() > kMaxCipherInput || aad.size() > kMaxCipherInput) return std::nullopt;
    CipherCtx c;
    if (!c.ctx) return std::nullopt;
    EncryptedCellBlob blob;
    blob.nonce.resize(12);
    if (!random_bytes(blob.nonce)) return std::nullopt;
    blob.tag.resize(16);
    blob.ciphertext.resize(plaintext.size());
    int len = 0;
    if (EVP_EncryptInit_ex(c.ctx, EVP_aes_256_gcm(), nullptr, nullptr, nullptr) != 1 ||
        EVP_CIPHER_CTX_ctrl(c.ctx, EVP_CTRL_GCM_SET_IVLEN, static_cast<int>(blob.nonce.size()), nullptr) != 1 ||
        EVP_EncryptInit_ex(c.ctx, nullptr, nullptr, key.data(), blob.nonce.data()) != 1)
        return std::nullopt;
    if (!aad.empty() && EVP_EncryptUpdate(c.ctx, nullptr, &len, aad.data(), static_cast<int>(aad.size())) != 1) return std::nullopt;
    int out_len = 0;
    if (!plaintext.empty() &&
        EVP_EncryptUpdate(c.ctx, blob.ciphertext.data(), &out_len, plaintext.data(), static_cast<int>(plaintext.size())) != 1)
        return std::nullopt;
    uint8_t tail[16];
    if (EVP_EncryptFinal_ex(c.ctx, tail, &len) != 1 || len != 0) return std::nullopt; // GCM emits no final block
    if (EVP_CIPHER_CTX_ctrl(c.ctx, EVP_CTRL_GCM_GET_TAG, static_cast<int>(blob.tag.size()), blob.tag.data()) != 1)
        return std::nullopt;
    blob.ciphertext.resize(static_cast<size_t>(out_len));
    return blob;
}

std::optional<std::vector<uint8_t>> aes256_gcm_decrypt(
    std::span<const uint8_t, 32> key,
    const EncryptedCellBlob& blob,
    std::span<const uint8_t> aad) {
    if (blob.nonce.size() != 12 || blob.tag.size() != 16) return std::nullopt;
    if (blob.ciphertext.size() > kMaxCipherInput || aad.size() > kMaxCipherInput) return std::nullopt;
    CipherCtx c;
    if (!c.ctx) return std::nullopt;
    int len = 0;
    if (EVP_DecryptInit_ex(c.ctx, EVP_aes_256_gcm(), nullptr, nullptr, nullptr) != 1 ||
        EVP_CIPHER_CTX_ctrl(c.ctx, EVP_CTRL_GCM_SET_IVLEN, 12, nullptr) != 1 ||
        EVP_DecryptInit_ex(c.ctx, nullptr, nullptr, key.data(), blob.nonce.data()) != 1)
        return std::nullopt;
    if (!aad.empty() && EVP_DecryptUpdate(c.ctx, nullptr, &len, aad.data(), static_cast<int>(aad.size())) != 1) return std::nullopt;
    std::vector<uint8_t> plain(blob.ciphertext.size());
    int out_len = 0;
    if (!blob.ciphertext.empty() &&
        EVP_DecryptUpdate(c.ctx, plain.data(), &out_len, blob.ciphertext.data(), static_cast<int>(blob.ciphertext.size())) != 1) {
        secure_zero_memory(plain.data(), plain.size());
        return std::nullopt;
    }
    std::array<uint8_t, 16> tag{};
    std::copy(blob.tag.begin(), blob.tag.end(), tag.begin());
    uint8_t tail[16];
    if (EVP_CIPHER_CTX_ctrl(c.ctx, EVP_CTRL_GCM_SET_TAG, 16, tag.data()) != 1 || EVP_DecryptFinal_ex(c.ctx, tail, &len) != 1) {
        secure_zero_memory(plain.data(), plain.size()); // authentication failed: nothing leaves
        return std::nullopt;
    }
    plain.resize(static_cast<size_t>(out_len));
    return plain;
}
#else
// Fail-closed until a platform crypto backend is linked (build with OpenSSL's libcrypto installed).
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
#endif

} // namespace aegis::security
