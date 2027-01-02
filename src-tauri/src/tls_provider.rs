//! TLS の暗号の実装（ring）を 1 か所で選ぶ。

use rustls::crypto::CryptoProvider;

/// ring を使う暗号の実装を返す。
///
/// rustls 0.23.48 から、ring の `default_provider` は非推奨になった（耐量子の鍵交換に
/// 対応しないため）。aws-lc-rs に切り替えるまで、非推奨の警告はここだけで受ける。
#[allow(deprecated)]
pub(crate) fn ring_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}
