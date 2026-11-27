#pragma once

#include "core/storage.hpp"
#include "core/workbook.hpp"

#include <array>
#include <cstdint>
#include <map>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace aegis::security {

// Cryptographic primitives powered by Windows CNG (bcrypt.lib)
[[nodiscard]] std::string sha256_hex(std::span<const uint8_t> data);
[[nodiscard]] std::string sha256_hex(std::string_view text);
[[nodiscard]] std::string to_hex(std::span<const uint8_t> data);
[[nodiscard]] std::optional<std::vector<uint8_t>> from_hex(std::string_view hex);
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

// Metadata persisted in .aegis files so passphrases can be verified on unlock
struct KeyMetadata {
    std::vector<uint8_t> salt;
    uint32_t iterations = 50'000;
    EncryptedCellBlob verifier; // AES-256-GCM encryption of "AEGIS_KEY_OK"
};

// Manages per-column AEAD keys in memory and scrubs them on lock/destruction
class CryptoKeyStore {
public:
    CryptoKeyStore() = default;
    ~CryptoKeyStore();

    CryptoKeyStore(const CryptoKeyStore&) = delete;
    CryptoKeyStore& operator=(const CryptoKeyStore&) = delete;

    void set_key(const std::string& key_id, const std::array<uint8_t, 32>& key);
    bool unlock_with_passphrase(
        const std::string& key_id,
        std::string_view passphrase,
        std::span<const uint8_t> salt,
        uint32_t iterations = 100'000);

    // OWASP 2023 guidance for PBKDF2-HMAC-SHA256 is >= 600,000 iterations.
    // Existing files keep the iteration count stored in their key metadata.
    static constexpr uint32_t kDefaultKdfIterations = 600'000;

    bool create_key_with_passphrase(
        const std::string& key_id,
        std::string_view passphrase,
        uint32_t iterations = kDefaultKdfIterations);
    bool unlock_with_passphrase_verified(
        const std::string& key_id,
        std::string_view passphrase);
    [[nodiscard]] bool has_metadata(std::string_view key_id) const;
    void set_key_metadata(const std::string& key_id, KeyMetadata meta);
    [[nodiscard]] const std::map<std::string, KeyMetadata>& all_key_metadata() const noexcept { return metadata_; }
    void clear_all_metadata() { metadata_.clear(); }

    void lock_key(const std::string& key_id);
    void lock_all();

    [[nodiscard]] bool is_unlocked(std::string_view key_id) const noexcept;
    [[nodiscard]] std::optional<std::array<uint8_t, 32>> get_key(std::string_view key_id) const;

    // Binds encryption, decryption & lock status hooks into a Workbook
    void attach_to_workbook(Workbook& wb) const;

    // Encrypts a plaintext cell string into an encrypted column using AAD = sheet:col:row
    bool encrypt_cell(
        Workbook& wb,
        const std::string& sheet_name,
        uint32_t col_idx,
        uint64_t row,
        std::string_view plaintext);

    // Converts an entire column in-place to/from AES-256-GCM encryption
    bool encrypt_existing_column(
        Workbook& wb,
        const std::string& sheet_name,
        uint32_t col_idx,
        const std::string& key_id,
        std::string_view passphrase,
        std::string& out_error);
    bool decrypt_column_to_plaintext(
        Workbook& wb,
        const std::string& sheet_name,
        uint32_t col_idx,
        std::string& out_error);

    // Legacy v1 AAD (sheet:column:row) - only used to read/upgrade older files
    [[nodiscard]] static std::string build_aad(
        std::string_view sheet_name,
        std::string_view col_name,
        uint64_t row);

    // AAD actually used for a cell: v2 binds the column's immutable enc_uid + key id,
    // so ciphertexts stay valid across renames, row inserts/deletes and sorting.
    [[nodiscard]] static std::string build_cell_aad(
        const ColumnSchema& col,
        std::string_view sheet_name,
        uint64_t row);

private:
    std::map<std::string, std::array<uint8_t, 32>> keys_;
    std::map<std::string, KeyMetadata> metadata_;
};

} // namespace aegis::security
