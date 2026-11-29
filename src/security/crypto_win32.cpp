#include "security/platform_crypto.hpp"

#include <windows.h>
#include <bcrypt.h>

#include <cstdio>
#include <cstring>

#ifndef NT_SUCCESS
#define NT_SUCCESS(Status) (((NTSTATUS)(Status)) >= 0)
#endif

namespace aegis::security {

namespace {

struct AlgHandle {
    BCRYPT_ALG_HANDLE h = nullptr;
    ~AlgHandle() {
        if (h) BCryptCloseAlgorithmProvider(h, 0);
    }
};

struct HashHandle {
    BCRYPT_HASH_HANDLE h = nullptr;
    ~HashHandle() {
        if (h) BCryptDestroyHash(h);
    }
};

struct KeyHandle {
    BCRYPT_KEY_HANDLE h = nullptr;
    ~KeyHandle() {
        if (h) BCryptDestroyKey(h);
    }
};

} // namespace

bool platform_crypto_available() noexcept { return true; }

void secure_zero_memory(void* ptr, size_t len) noexcept {
    if (ptr && len > 0) {
        SecureZeroMemory(ptr, len);
    }
}

std::string sha256_hex(std::span<const uint8_t> data) {
    AlgHandle alg;
    if (!NT_SUCCESS(BCryptOpenAlgorithmProvider(&alg.h, BCRYPT_SHA256_ALGORITHM, nullptr, 0))) {
        return {};
    }

    DWORD obj_len = 0, res_len = 0;
    if (!NT_SUCCESS(BCryptGetProperty(alg.h, BCRYPT_OBJECT_LENGTH, reinterpret_cast<PUCHAR>(&obj_len), sizeof(obj_len), &res_len, 0))) {
        return {};
    }
    std::vector<uint8_t> hash_obj(obj_len);
    HashHandle hh;
    if (!NT_SUCCESS(BCryptCreateHash(alg.h, &hh.h, hash_obj.data(), obj_len, nullptr, 0, 0))) {
        return {};
    }
    if (!data.empty()) {
        if (!NT_SUCCESS(BCryptHashData(hh.h, const_cast<PUCHAR>(data.data()), static_cast<ULONG>(data.size()), 0))) {
            return {};
        }
    }
    std::array<uint8_t, 32> digest{};
    if (!NT_SUCCESS(BCryptFinishHash(hh.h, digest.data(), static_cast<ULONG>(digest.size()), 0))) {
        return {};
    }

    char hex[65]{};
    for (size_t i = 0; i < digest.size(); ++i) {
        std::snprintf(hex + i * 2, 3, "%02x", digest[i]);
    }
    return std::string(hex, 64);
}

std::string sha256_hex(std::string_view text) {
    return sha256_hex(std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(text.data()), text.size()));
}

bool random_bytes(std::span<uint8_t> out) {
    if (out.empty()) return true;
    return NT_SUCCESS(BCryptGenRandom(nullptr, out.data(), static_cast<ULONG>(out.size()), BCRYPT_USE_SYSTEM_PREFERRED_RNG));
}

std::optional<std::array<uint8_t, 32>> derive_key_pbkdf2(
    std::string_view passphrase,
    std::span<const uint8_t> salt,
    uint32_t iterations) {
    AlgHandle alg;
    if (!NT_SUCCESS(BCryptOpenAlgorithmProvider(&alg.h, BCRYPT_SHA256_ALGORITHM, nullptr, BCRYPT_ALG_HANDLE_HMAC_FLAG))) {
        return std::nullopt;
    }
    std::array<uint8_t, 32> key{};
    NTSTATUS st = BCryptDeriveKeyPBKDF2(
        alg.h,
        const_cast<PUCHAR>(reinterpret_cast<const uint8_t*>(passphrase.data())),
        static_cast<ULONG>(passphrase.size()),
        const_cast<PUCHAR>(salt.data()),
        static_cast<ULONG>(salt.size()),
        iterations,
        key.data(),
        static_cast<ULONG>(key.size()),
        0);
    if (!NT_SUCCESS(st)) {
        secure_zero_memory(key.data(), key.size());
        return std::nullopt;
    }
    return key;
}

std::optional<EncryptedCellBlob> aes256_gcm_encrypt(
    std::span<const uint8_t, 32> key,
    std::span<const uint8_t> plaintext,
    std::span<const uint8_t> aad) {
    AlgHandle alg;
    if (!NT_SUCCESS(BCryptOpenAlgorithmProvider(&alg.h, BCRYPT_AES_ALGORITHM, nullptr, 0))) {
        return std::nullopt;
    }
    if (!NT_SUCCESS(BCryptSetProperty(
            alg.h,
            BCRYPT_CHAINING_MODE,
            reinterpret_cast<PUCHAR>(const_cast<wchar_t*>(BCRYPT_CHAIN_MODE_GCM)),
            static_cast<ULONG>(sizeof(BCRYPT_CHAIN_MODE_GCM)),
            0))) {
        return std::nullopt;
    }

    KeyHandle kh;
    if (!NT_SUCCESS(BCryptGenerateSymmetricKey(
            alg.h, &kh.h, nullptr, 0, const_cast<PUCHAR>(key.data()), static_cast<ULONG>(key.size()), 0))) {
        return std::nullopt;
    }

    EncryptedCellBlob blob;
    blob.nonce.resize(12);
    if (!random_bytes(blob.nonce)) return std::nullopt;
    blob.tag.resize(16);
    blob.ciphertext.resize(plaintext.size());

    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO auth_info;
    BCRYPT_INIT_AUTH_MODE_INFO(auth_info);
    auth_info.pbNonce = blob.nonce.data();
    auth_info.cbNonce = static_cast<ULONG>(blob.nonce.size());
    auth_info.pbAuthData = aad.empty() ? nullptr : const_cast<PUCHAR>(aad.data());
    auth_info.cbAuthData = static_cast<ULONG>(aad.size());
    auth_info.pbTag = blob.tag.data();
    auth_info.cbTag = static_cast<ULONG>(blob.tag.size());

    uint8_t dummy = 0;
    PUCHAR in_ptr = plaintext.empty() ? &dummy : const_cast<PUCHAR>(plaintext.data());
    PUCHAR out_ptr = blob.ciphertext.empty() ? &dummy : blob.ciphertext.data();
    ULONG cb_out = 0;

    NTSTATUS st = BCryptEncrypt(
        kh.h,
        in_ptr,
        static_cast<ULONG>(plaintext.size()),
        &auth_info,
        nullptr,
        0,
        out_ptr,
        static_cast<ULONG>(blob.ciphertext.size()),
        &cb_out,
        0);
    if (!NT_SUCCESS(st)) {
        return std::nullopt;
    }
    blob.ciphertext.resize(cb_out);
    return blob;
}

std::optional<std::vector<uint8_t>> aes256_gcm_decrypt(
    std::span<const uint8_t, 32> key,
    const EncryptedCellBlob& blob,
    std::span<const uint8_t> aad) {
    if (blob.nonce.size() != 12 || blob.tag.size() != 16) {
        return std::nullopt;
    }

    AlgHandle alg;
    if (!NT_SUCCESS(BCryptOpenAlgorithmProvider(&alg.h, BCRYPT_AES_ALGORITHM, nullptr, 0))) {
        return std::nullopt;
    }
    if (!NT_SUCCESS(BCryptSetProperty(
            alg.h,
            BCRYPT_CHAINING_MODE,
            reinterpret_cast<PUCHAR>(const_cast<wchar_t*>(BCRYPT_CHAIN_MODE_GCM)),
            static_cast<ULONG>(sizeof(BCRYPT_CHAIN_MODE_GCM)),
            0))) {
        return std::nullopt;
    }

    KeyHandle kh;
    if (!NT_SUCCESS(BCryptGenerateSymmetricKey(
            alg.h, &kh.h, nullptr, 0, const_cast<PUCHAR>(key.data()), static_cast<ULONG>(key.size()), 0))) {
        return std::nullopt;
    }

    std::vector<uint8_t> plain(blob.ciphertext.size());
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO auth_info;
    BCRYPT_INIT_AUTH_MODE_INFO(auth_info);
    auth_info.pbNonce = const_cast<PUCHAR>(blob.nonce.data());
    auth_info.cbNonce = static_cast<ULONG>(blob.nonce.size());
    auth_info.pbAuthData = aad.empty() ? nullptr : const_cast<PUCHAR>(aad.data());
    auth_info.cbAuthData = static_cast<ULONG>(aad.size());
    auth_info.pbTag = const_cast<PUCHAR>(blob.tag.data());
    auth_info.cbTag = static_cast<ULONG>(blob.tag.size());

    uint8_t dummy = 0;
    PUCHAR in_ptr = blob.ciphertext.empty() ? &dummy : const_cast<PUCHAR>(blob.ciphertext.data());
    PUCHAR out_ptr = plain.empty() ? &dummy : plain.data();
    ULONG cb_out = 0;

    NTSTATUS st = BCryptDecrypt(
        kh.h,
        in_ptr,
        static_cast<ULONG>(blob.ciphertext.size()),
        &auth_info,
        nullptr,
        0,
        out_ptr,
        static_cast<ULONG>(plain.size()),
        &cb_out,
        0);
    if (!NT_SUCCESS(st)) {
        secure_zero_memory(plain.data(), plain.size());
        return std::nullopt;
    }
    plain.resize(cb_out);
    return plain;
}

} // namespace aegis::security
