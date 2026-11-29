//! sahaoku: saha verisi okuyucu.
//!
//! Komut satırı aracı `main.rs` içindedir. Asıl iş bu kütüphanedeki modüllerde
//! yapılır; böylece entegrasyon testleri (`tests/` klasörü) aynı kodu doğrudan
//! çağırabilir.

pub mod alan;
pub mod okuyucu;
pub mod ornek_csv;
pub mod ozet;
pub mod simulator;
