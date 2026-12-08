//! R9 可选端到端加密（E2EE）—— 作用于 **CRDT 更新层**，不是渲染后的 Markdown。
//!
//! 为什么是这一层（对齐需求 R9 的硬约束）：
//! - 需求第 96 行：「如果选择 CRDT 同步，加密必须作用于 CRDT 更新层或存储层，
//!   而不是对渲染后的 Markdown 加密后再同步。加密与合并的先后顺序需要在数据模型阶段定死。」
//! - 因此 `.md` 本地永远是明文（R4 数据所有权底线），只有**离开本机**的
//!   `.crdt` 快照被加密。远端（WebDAV）只看到密文。
//! - 合并语义不变：拿到的密文先解密再 `merge`，CRDT 消解冲突仍然有效。
//!
//! 加密方案：
//! - **XChaCha20-Poly1305**（AEAD，24 字节随机 nonce）。选 XChaCha 而非 ChaCha，
//!   是因为 24 字节 nonce 可以用纯随机生成而不必担心碰撞（12 字节 nonce 在
//!   长期大量写入下有生日界风险），换密钥/重置计数器都不需要。
//! - 密钥派生：用户口令 → **Argon2id**（内存 19MiB / 2 轮 / 1 并行，OWASP 2024 基线），
//!   每库一个随机 salt（存在 `meta.json`，非机密）。
//! - 密文封装格式（自描述、可演进）：
//!   `"NEAE1"` 魔数(5) + version(1) + salt(16) + nonce(24) + ciphertext+tag
//!   魔数让「明文 vs 密文」可在读取时无歧义判别，也便于未来换算法。
//!
//! 边界：
//! - 默认关闭。开启需用户显式给口令；口令不落盘，只在本次会话内存中派生密钥。
//! - 关掉 E2EE 后，已加密的远端快照仍可读（解密需要口令），但本地明文照常工作。

use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, OsRng};
use chacha20poly1305::aead::rand_core::RngCore;
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

use argon2::{Algorithm, Argon2, Params, Version};

/// 密文魔数（5 字节）。
pub const MAGIC: &[u8; 5] = b"NEAE1";
/// 当前格式版本。
pub const VERSION: u8 = 1;
/// 盐长度（字节）。
pub const SALT_LEN: usize = 16;
/// XChaCha20 nonce 长度（字节）。
pub const NONCE_LEN: usize = 24;

/// 派生密钥的默认 Argon2id 参数（OWASP 2024 推荐基线之一：19MiB / 2 轮）。
pub fn default_params() -> Params {
    Params::new(19 * 1024, 2, 1, Some(32)).expect("Argon2 参数恒定合法")
}

/// 从口令与盐派生出 32 字节密钥。
pub fn derive_key(password: &str, salt: &[u8]) -> Result<[u8; 32], String> {
    let params = default_params();
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = [0u8; 32];
    argon
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| format!("派生加密密钥失败: {e}"))?;
    Ok(key)
}

/// 生成随机盐。
pub fn random_salt() -> [u8; SALT_LEN] {
    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    salt
}

/// 用已派生的密钥加密一段字节，返回自描述封装。
pub fn encrypt_with_key(key: &[u8; 32], plain: &[u8], salt: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = XNonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plain)
        .map_err(|_| "加密失败".to_string())?;

    let mut out = Vec::with_capacity(MAGIC.len() + 1 + SALT_LEN + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    // 盐长度固定 16，不做变长编码；长度不符视为损坏
    let salt_slice = &salt[..salt.len().min(SALT_LEN)];
    out.extend_from_slice(salt_slice);
    out.resize(MAGIC.len() + 1 + SALT_LEN, 0); // 盐不足时补零（正常不会发生）
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// 用口令加密（内部派生密钥）。便捷函数，适合一次性场景。
#[allow(dead_code)] // 对外备用 API（命令层走 SyncCipher 复用派生密钥）
pub fn encrypt(password: &str, plain: &[u8]) -> Result<Vec<u8>, String> {
    let salt = random_salt();
    let key = derive_key(password, &salt)?;
    encrypt_with_key(&key, plain, &salt)
}

/// 判断一段字节是否是本格式的密文。
pub fn is_encrypted(data: &[u8]) -> bool {
    data.len() >= MAGIC.len() + 1 && &data[..MAGIC.len()] == MAGIC
}

/// 从封装里读出盐（用于口令派生）。明文返回 `None`。
#[allow(dead_code)] // 对外备用 API（库盐已在 meta.json 持久化）
pub fn extract_salt(data: &[u8]) -> Option<Vec<u8>> {
    if !is_encrypted(data) || data.len() < MAGIC.len() + 1 + SALT_LEN {
        return None;
    }
    let start = MAGIC.len() + 1;
    Some(data[start..start + SALT_LEN].to_vec())
}

/// 用已派生的密钥解密。
pub fn decrypt_with_key(key: &[u8; 32], data: &[u8]) -> Result<Vec<u8>, String> {
    let header = MAGIC.len() + 1 + SALT_LEN + NONCE_LEN;
    if !is_encrypted(data) {
        return Err("数据不是本格式的密文".to_string());
    }
    if data.len() < header {
        return Err("密文头部不完整".to_string());
    }
    let version = data[MAGIC.len()];
    if version != VERSION {
        return Err(format!("不支持的密文版本: {version}"));
    }
    let nonce_start = MAGIC.len() + 1 + SALT_LEN;
    let nonce = XNonce::from_slice(&data[nonce_start..nonce_start + NONCE_LEN]);
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt(nonce, &data[header..])
        .map_err(|_| "解密失败：口令错误或数据损坏".to_string())
}

/// 用口令解密（从封装里读盐再派生密钥）。
#[allow(dead_code)] // 对外备用 API
pub fn decrypt(password: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let salt = extract_salt(data).ok_or("密文缺少盐，无法解密")?;
    let key = derive_key(password, &salt)?;
    decrypt_with_key(&key, data)
}

/// 把密钥编码成 base64（仅供调试/导出用，不落盘）。
#[allow(dead_code)] // 对外备用 API
pub fn key_to_base64(key: &[u8; 32]) -> String {
    base64::engine::general_purpose::STANDARD.encode(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_with_password() {
        let plain = b"# CRDT snapshot bytes \x00\x01\x02";
        let enc = encrypt("correct horse battery staple", plain).unwrap();
        assert!(is_encrypted(&enc));
        assert_ne!(&enc[..], &plain[..]);
        let dec = decrypt("correct horse battery staple", &enc).unwrap();
        assert_eq!(dec, plain.to_vec());
    }

    #[test]
    fn wrong_password_fails() {
        let enc = encrypt("right", b"secret").unwrap();
        let err = decrypt("wrong", &enc).unwrap_err();
        assert!(err.contains("解密失败"), "实际错误: {err}");
    }

    #[test]
    fn plaintext_is_not_detected_as_ciphertext() {
        assert!(!is_encrypted(b"just some crdt bytes"));
        assert!(!is_encrypted(b""));
        assert!(!is_encrypted(b"NEAE"));
    }

    #[test]
    fn nonce_differs_across_encryptions() {
        let a = encrypt("pw", b"same").unwrap();
        let b = encrypt("pw", b"same").unwrap();
        assert_ne!(a, b, "相同明文两次加密结果必须不同（nonce 随机）");
    }

    #[test]
    fn same_key_reuse_works_with_salt() {
        let salt = random_salt();
        let key = derive_key("pw", &salt).unwrap();
        let enc = encrypt_with_key(&key, b"payload", &salt).unwrap();
        assert_eq!(extract_salt(&enc).unwrap(), salt.to_vec());
        assert_eq!(decrypt_with_key(&key, &enc).unwrap(), b"payload".to_vec());
    }

    #[test]
    fn corrupted_ciphertext_is_rejected() {
        let mut enc = encrypt("pw", b"payload").unwrap();
        let last = enc.len() - 1;
        enc[last] ^= 0xff;
        assert!(decrypt("pw", &enc).is_err(), "篡改后必须校验失败");
    }
}
