#include "security/crypto.hpp"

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

std::string to_hex(std::span<const uint8_t> data) {
    static constexpr char kHex[] = "0123456789abcdef";
    std::string out;
    out.reserve(data.size() * 2);
    for (uint8_t b : data) {
        out.push_back(kHex[b >> 4]);
        out.push_back(kHex[b & 0x0F]);
    }
    return out;
}

std::optional<std::vector<uint8_t>> from_hex(std::string_view hex) {
    if ((hex.size() % 2) != 0) return std::nullopt;
    auto nibble = [](char c) -> int {
        if (c >= '0' && c <= '9') return c - '0';
        if (c >= 'a' && c <= 'f') return c - 'a' + 10;
        if (c >= 'A' && c <= 'F') return c - 'A' + 10;
        return -1;
    };
    std::vector<uint8_t> out;
    out.reserve(hex.size() / 2);
    for (size_t i = 0; i < hex.size(); i += 2) {
        int hi = nibble(hex[i]);
        int lo = nibble(hex[i + 1]);
        if (hi < 0 || lo < 0) return std::nullopt;
        out.push_back(static_cast<uint8_t>((hi << 4) | lo));
    }
    return out;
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
        SecureZeroMemory(key.data(), key.size());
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
        SecureZeroMemory(plain.data(), plain.size());
        return std::nullopt;
    }
    plain.resize(cb_out);
    return plain;
}

// ============================================================================
// CryptoKeyStore
// ============================================================================
CryptoKeyStore::~CryptoKeyStore() {
    lock_all();
}

void CryptoKeyStore::set_key(const std::string& key_id, const std::array<uint8_t, 32>& key) {
    keys_[key_id] = key;
}

bool CryptoKeyStore::unlock_with_passphrase(
    const std::string& key_id,
    std::string_view passphrase,
    std::span<const uint8_t> salt,
    uint32_t iterations) {
    auto k = derive_key_pbkdf2(passphrase, salt, iterations);
    if (!k) return false;
    keys_[key_id] = *k;
    SecureZeroMemory(k->data(), k->size());
    return true;
}

void CryptoKeyStore::lock_key(const std::string& key_id) {
    auto it = keys_.find(key_id);
    if (it != keys_.end()) {
        SecureZeroMemory(it->second.data(), it->second.size());
        keys_.erase(it);
    }
}

void CryptoKeyStore::lock_all() {
    for (auto& [_, k] : keys_) {
        SecureZeroMemory(k.data(), k.size());
    }
    keys_.clear();
}

bool CryptoKeyStore::is_unlocked(std::string_view key_id) const noexcept {
    return keys_.find(std::string(key_id)) != keys_.end();
}

std::optional<std::array<uint8_t, 32>> CryptoKeyStore::get_key(std::string_view key_id) const {
    auto it = keys_.find(std::string(key_id));
    if (it == keys_.end()) return std::nullopt;
    return it->second;
}

std::string CryptoKeyStore::build_aad(std::string_view sheet_name, std::string_view col_name, uint64_t row) {
    return std::string(sheet_name) + ":" + std::string(col_name) + ":" + std::to_string(row);
}

std::string CryptoKeyStore::build_cell_aad(const ColumnSchema& col, std::string_view sheet_name, uint64_t row) {
    if (col.enc_uid.empty()) return build_aad(sheet_name, col.name, row);
    return "AEGIS-AAD-v2|" + col.enc_uid + "|" + col.key_id;
}

namespace {
std::span<const uint8_t> as_bytes_sv(std::string_view s) {
    return std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(s.data()), s.size());
}
} // namespace

void CryptoKeyStore::attach_to_workbook(Workbook& wb) const {
    CryptoHooks hooks;
    hooks.is_key_unlocked = [this](std::string_view key_id) {
        return this->is_unlocked(key_id);
    };
    hooks.decrypt_cell = [this](
                             const ColumnSchema& col,
                             std::string_view sheet,
                             uint64_t row,
                             const EncryptedCellBlob& blob) -> std::optional<std::string> {
        auto key = this->get_key(col.key_id);
        if (!key) return std::nullopt;
        std::string aad = build_cell_aad(col, sheet, row);
        auto plain = aes256_gcm_decrypt(std::span<const uint8_t, 32>(*key), blob, as_bytes_sv(aad));
        SecureZeroMemory(key->data(), key->size());
        if (!plain) return std::nullopt;
        std::string out(plain->begin(), plain->end());
        SecureZeroMemory(plain->data(), plain->size());
        return out;
    };
    hooks.encrypt_cell = [this](
                             const ColumnSchema& col,
                             std::string_view sheet,
                             uint64_t row,
                             std::string_view plaintext) -> std::optional<EncryptedCellBlob> {
        auto key = this->get_key(col.key_id);
        if (!key) return std::nullopt;
        std::string aad = build_cell_aad(col, sheet, row);
        auto blob = aes256_gcm_encrypt(std::span<const uint8_t, 32>(*key), as_bytes_sv(plaintext), as_bytes_sv(aad));
        SecureZeroMemory(key->data(), key->size());
        return blob;
    };
    wb.set_crypto_hooks(std::move(hooks));
}

bool CryptoKeyStore::create_key_with_passphrase(
    const std::string& key_id,
    std::string_view passphrase,
    uint32_t iterations) {
    if (key_id.empty() || passphrase.empty()) return false;
    KeyMetadata meta;
    meta.salt.resize(16);
    if (!random_bytes(meta.salt)) return false;
    meta.iterations = iterations;

    auto k = derive_key_pbkdf2(passphrase, meta.salt, iterations);
    if (!k) return false;

    static constexpr char kCheck[] = "AEGIS_KEY_OK";
    std::string aad = "verifier:" + key_id;
    auto verifier = aes256_gcm_encrypt(
        std::span<const uint8_t, 32>(*k),
        std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(kCheck), sizeof(kCheck) - 1),
        std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(aad.data()), aad.size()));
    if (!verifier) {
        SecureZeroMemory(k->data(), k->size());
        return false;
    }
    meta.verifier = std::move(*verifier);
    metadata_[key_id] = std::move(meta);
    keys_[key_id] = *k;
    SecureZeroMemory(k->data(), k->size());
    return true;
}

bool CryptoKeyStore::unlock_with_passphrase_verified(
    const std::string& key_id,
    std::string_view passphrase) {
    auto it = metadata_.find(key_id);
    if (it == metadata_.end()) return false;
    auto k = derive_key_pbkdf2(passphrase, it->second.salt, it->second.iterations);
    if (!k) return false;

    std::string aad = "verifier:" + key_id;
    auto dec = aes256_gcm_decrypt(
        std::span<const uint8_t, 32>(*k),
        it->second.verifier,
        std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(aad.data()), aad.size()));
    if (!dec) {
        SecureZeroMemory(k->data(), k->size());
        return false;
    }
    std::string check(dec->begin(), dec->end());
    if (check != "AEGIS_KEY_OK") {
        SecureZeroMemory(k->data(), k->size());
        return false;
    }
    keys_[key_id] = *k;
    SecureZeroMemory(k->data(), k->size());
    return true;
}

bool CryptoKeyStore::has_metadata(std::string_view key_id) const {
    return metadata_.find(std::string(key_id)) != metadata_.end();
}

void CryptoKeyStore::set_key_metadata(const std::string& key_id, KeyMetadata meta) {
    metadata_[key_id] = std::move(meta);
}

bool CryptoKeyStore::encrypt_cell(
    Workbook& wb,
    const std::string& sheet_name,
    uint32_t col_idx,
    uint64_t row,
    std::string_view plaintext) {
    Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh || col_idx >= sh->columns.size()) return false;
    Column& col = sh->columns[col_idx];
    if (!col.schema.encrypted) return false;
    auto key = get_key(col.schema.key_id);
    if (!key) return false;
    if (col.schema.enc_uid.empty()) {
        if (!col.encrypted_blobs_map().empty()) {
            std::string err;
            wb.upgrade_legacy_encryption(err, sh->name);
            if (col.schema.enc_uid.empty()) return false;
        } else {
            col.schema.enc_uid = generate_column_uid();
        }
    }

    std::string aad = build_cell_aad(col.schema, sh->name, row);
    auto blob = aes256_gcm_encrypt(
        std::span<const uint8_t, 32>(*key),
        std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(plaintext.data()), plaintext.size()),
        std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(aad.data()), aad.size()));
    if (!blob) return false;

    col.set_encrypted_blob(row, std::move(*blob));
    sh->max_row = std::max(sh->max_row, row + 1);
    return true;
}

bool CryptoKeyStore::encrypt_existing_column(
    Workbook& wb,
    const std::string& sheet_name,
    uint32_t col_idx,
    const std::string& key_id,
    std::string_view passphrase,
    std::string& out_error) {
    Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh || col_idx >= sh->columns.size()) {
        out_error = "Invalid sheet or column index";
        return false;
    }
    Column& col = sh->columns[col_idx];
    if (col.schema.encrypted) {
        out_error = "Column is already encrypted";
        return false;
    }
    if (!col.formulas_map().empty()) {
        out_error = "Cannot encrypt a column containing formulas";
        return false;
    }

    if (has_metadata(key_id)) {
        if (!is_unlocked(key_id) && !unlock_with_passphrase_verified(key_id, passphrase)) {
            out_error = "Incorrect passphrase for existing key '" + key_id + "'";
            return false;
        }
    } else if (!is_unlocked(key_id)) {
        if (!create_key_with_passphrase(key_id, passphrase)) {
            out_error = "Failed to derive encryption key";
            return false;
        }
    }

    auto key = get_key(key_id);
    if (!key) {
        out_error = "Key not unlocked";
        return false;
    }

    ColumnSchema target_schema = col.schema;
    target_schema.encrypted = true;
    target_schema.key_id = key_id;
    target_schema.enc_uid = generate_column_uid();

    auto rows = col.occupied_rows();
    std::vector<std::pair<uint64_t, EncryptedCellBlob>> encrypted;
    encrypted.reserve(rows.size());
    for (uint64_t r : rows) {
        CellValue val = col.get_raw_non_formula_value(r);
        if (val.is_empty()) continue;
        std::string plain = val.to_storage_string(true);
        std::string aad = build_cell_aad(target_schema, sh->name, r);
        auto blob = aes256_gcm_encrypt(
            std::span<const uint8_t, 32>(*key),
            std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(plain.data()), plain.size()),
            std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(aad.data()), aad.size()));
        if (!blob) {
            out_error = "AES-256-GCM encryption failed";
            return false;
        }
        encrypted.emplace_back(r, std::move(*blob));
    }

    for (uint64_t r : rows) {
        col.clear_cell(r);
    }
    col.schema = target_schema;
    for (auto& [r, blob] : encrypted) {
        col.set_encrypted_blob(r, std::move(blob));
    }
    // Plaintext must not survive in the commit log, AI drafts or the in-memory undo stack
    wb.versioning().redact_column(sh->name, col_idx);
    wb.clear_undo_history();
    attach_to_workbook(wb);
    wb.rebuild_dag_and_recalc_all();
    return true;
}

bool CryptoKeyStore::decrypt_column_to_plaintext(
    Workbook& wb,
    const std::string& sheet_name,
    uint32_t col_idx,
    std::string& out_error) {
    Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh || col_idx >= sh->columns.size()) {
        out_error = "Invalid sheet or column index";
        return false;
    }
    Column& col = sh->columns[col_idx];
    if (!col.schema.encrypted) {
        return true;
    }
    auto key = get_key(col.schema.key_id);
    if (!key) {
        out_error = "Unlock key '" + col.schema.key_id + "' before disabling column encryption";
        return false;
    }

    auto rows = col.encrypted_rows();
    std::vector<std::pair<uint64_t, CellValue>> plain_cells;
    plain_cells.reserve(rows.size());
    for (uint64_t r : rows) {
        const auto* blob = col.get_encrypted_blob(r);
        if (!blob) continue;
        std::string aad = build_cell_aad(col.schema, sh->name, r);
        auto plain = aes256_gcm_decrypt(
            std::span<const uint8_t, 32>(*key),
            *blob,
            std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(aad.data()), aad.size()));
        if (!plain) {
            out_error = "AEAD authentication failed while decrypting row " + std::to_string(r + 1);
            return false;
        }
        std::string s(plain->begin(), plain->end());
        auto pr = parse_strict_value(s, col.schema.type, col.schema.unit);
        plain_cells.emplace_back(r, pr.ok ? pr.value : CellValue::from_string(s));
    }

    for (uint64_t r : rows) {
        col.clear_cell(r);
    }
    col.schema.encrypted = false;
    col.schema.key_id.clear();
    col.schema.enc_uid.clear();
    for (auto& [r, val] : plain_cells) {
        col.set_value(r, val);
    }
    wb.clear_undo_history();
    wb.rebuild_dag_and_recalc_all();
    return true;
}

} // namespace aegis::security
