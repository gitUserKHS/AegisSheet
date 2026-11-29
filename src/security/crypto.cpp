#include "security/crypto.hpp"

#include <algorithm>
#include <cstring>

namespace aegis::security {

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

// ============================================================================
// CryptoKeyStore (Platform-Agnostic; uses platform_crypto.hpp primitives)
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
    secure_zero_memory(k->data(), k->size());
    return true;
}

void CryptoKeyStore::lock_key(const std::string& key_id) {
    auto it = keys_.find(key_id);
    if (it != keys_.end()) {
        secure_zero_memory(it->second.data(), it->second.size());
        keys_.erase(it);
    }
}

void CryptoKeyStore::lock_all() {
    for (auto& [_, k] : keys_) {
        secure_zero_memory(k.data(), k.size());
    }
    keys_.clear();
}

bool CryptoKeyStore::is_unlocked(std::string_view key_id) const noexcept {
    return keys_.find(std::string(key_id)) != keys_.end();
}

std::optional<KeyCopy> CryptoKeyStore::get_key(std::string_view key_id) const {
    auto it = keys_.find(std::string(key_id));
    if (it == keys_.end()) return std::nullopt;
    return KeyCopy(it->second);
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
        secure_zero_memory(key->data(), key->size());
        if (!plain) return std::nullopt;
        std::string out(plain->begin(), plain->end());
        secure_zero_memory(plain->data(), plain->size());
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
        secure_zero_memory(key->data(), key->size());
        return blob;
    };
    wb.set_crypto_hooks(std::move(hooks));
}

bool CryptoKeyStore::create_key_with_passphrase(
    const std::string& key_id,
    std::string_view passphrase,
    uint32_t iterations) {
    if (key_id.empty() || passphrase.empty()) return false;
    if (iterations < kMinKdfIterations || iterations > kMaxKdfIterations) return false; // same range the loader accepts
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
        secure_zero_memory(k->data(), k->size());
        return false;
    }
    meta.verifier = std::move(*verifier);
    metadata_[key_id] = std::move(meta);
    keys_[key_id] = *k;
    secure_zero_memory(k->data(), k->size());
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
        secure_zero_memory(k->data(), k->size());
        return false;
    }
    std::string check(dec->begin(), dec->end());
    if (check != "AEGIS_KEY_OK") {
        secure_zero_memory(k->data(), k->size());
        return false;
    }
    keys_[key_id] = *k;
    secure_zero_memory(k->data(), k->size());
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
    // Other scenario branches hold their own values of this column: encrypt them with the same
    // key identity so those branches keep their data, then scrub any plaintext that is left
    wb.versioning().encrypt_scenario_column(
        sh->name, col_idx, target_schema,
        [&](uint64_t row, std::string_view plain) -> std::optional<EncryptedCellBlob> {
            const std::string aad = build_cell_aad(target_schema, sh->name, row);
            return aes256_gcm_encrypt(
                std::span<const uint8_t, 32>(*key),
                std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(plain.data()), plain.size()),
                std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(aad.data()), aad.size()));
        });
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

    // Scenario branches hold their own ciphertext of this column: decrypt it the same way so a
    // later merge does not see an encrypted column on one side and a plaintext one on the other
    const ColumnSchema encrypted_schema = col.schema;
    wb.versioning().decrypt_scenario_column(
        sh->name, col_idx, encrypted_schema,
        [&](uint64_t row, const EncryptedCellBlob& blob) -> std::optional<std::string> {
            const std::string aad = build_cell_aad(encrypted_schema, sh->name, row);
            auto plain = aes256_gcm_decrypt(
                std::span<const uint8_t, 32>(*key), blob,
                std::span<const uint8_t>(reinterpret_cast<const uint8_t*>(aad.data()), aad.size()));
            if (!plain) return std::nullopt;
            std::string text(plain->begin(), plain->end());
            secure_zero_memory(plain->data(), plain->size());
            return text;
        });

    for (uint64_t r : rows) {
        col.clear_cell(r);
    }
    col.schema.encrypted = false;
    col.schema.key_id.clear();
    col.schema.enc_uid.clear();
    for (auto& [r, val] : plain_cells) {
        col.set_value(r, val);
    }
    secure_zero_memory(key->data(), key->size());
    wb.clear_undo_history();
    wb.rebuild_dag_and_recalc_all();
    return true;
}

} // namespace aegis::security
