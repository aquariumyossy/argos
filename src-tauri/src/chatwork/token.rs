//! Chatwork API token storage (Windows DPAPI).

use std::fs;
use std::path::{Path, PathBuf};

use crate::secret::{protect, unprotect};

const TOKEN_FILE: &str = "chatwork_token.bin";

pub struct TokenStore {
    path: PathBuf,
}

impl TokenStore {
    pub fn file_path(&self) -> &Path {
        &self.path
    }
}

impl TokenStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(TOKEN_FILE),
        }
    }

    pub fn has_token(&self) -> bool {
        self.path.is_file()
    }

    pub fn clear_token(&self) -> Result<(), String> {
        if self.path.is_file() {
            fs::remove_file(&self.path).map_err(|e| format!("トークンの削除に失敗しました: {e}"))?;
        }
        Ok(())
    }

    pub fn save_token(&self, token: &str) -> Result<(), String> {
        let token = token.trim();
        if token.is_empty() {
            return self.clear_token();
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("設定フォルダを作れません: {e}"))?;
        }
        let protected = protect(token.as_bytes())?;
        fs::write(&self.path, &protected)
            .map_err(|e| format!("トークンの保存に失敗しました: {e}"))?;
        Ok(())
    }

    pub fn load_token(&self) -> Result<Option<String>, String> {
        if !self.path.is_file() {
            return Ok(None);
        }
        let blob = fs::read(&self.path).map_err(|e| format!("トークンの読み込みに失敗しました: {e}"))?;
        let plain = unprotect(&blob)?;
        let text = String::from_utf8(plain).map_err(|_| "トークンの形式が不正です".to_string())?;
        let text = text.trim().to_string();
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_token() {
        let dir = std::env::temp_dir().join(format!("argos-cw-token-{}", uuid::Uuid::new_v4()));
        let _ = fs::create_dir_all(&dir);
        let store = TokenStore::new(&dir);
        assert!(!store.has_token());
        store.save_token("secret-token").unwrap();
        assert!(store.has_token());
        assert_eq!(
            store.load_token().unwrap().as_deref(),
            Some("secret-token")
        );
        store.clear_token().unwrap();
        assert!(!store.has_token());
        let _ = fs::remove_dir_all(dir);
    }
}