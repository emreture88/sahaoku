//! Okunacak her değerin ("alan") tanımı ve ham register'lardan sayıya çevrilmesi.
//!
//! Modbus cihazları veriyi 16 bitlik "holding register"larda tutar. Bir enerji
//! sayacında gerilim tek bir register'a sığarken (ör. 2304 -> 230.4 V), toplam
//! enerji gibi büyük sayılar iki register'a (32 bit) yayılır. Bu modül, hangi
//! register'dan hangi tipte ve hangi çarpanla okunacağını tarif eder.

use std::str::FromStr;

use anyhow::{bail, Context, Result};

/// Register içeriğinin nasıl yorumlanacağı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VeriTipi {
    /// İşaretsiz 16 bit, tek register.
    U16,
    /// İşaretli 16 bit, tek register.
    I16,
    /// İşaretsiz 32 bit, iki register.
    U32,
    /// İşaretli 32 bit, iki register.
    I32,
    /// IEEE-754 32 bit kayan noktalı sayı, iki register.
    F32,
}

impl VeriTipi {
    /// Bu tipin kaç register kapladığı.
    pub fn register_sayisi(self) -> u16 {
        match self {
            VeriTipi::U16 | VeriTipi::I16 => 1,
            VeriTipi::U32 | VeriTipi::I32 | VeriTipi::F32 => 2,
        }
    }
}

impl FromStr for VeriTipi {
    type Err = anyhow::Error;

    fn from_str(metin: &str) -> Result<Self> {
        match metin.to_ascii_lowercase().as_str() {
            "u16" => Ok(VeriTipi::U16),
            "i16" => Ok(VeriTipi::I16),
            "u32" => Ok(VeriTipi::U32),
            "i32" => Ok(VeriTipi::I32),
            "f32" => Ok(VeriTipi::F32),
            diger => bail!("bilinmeyen veri tipi '{diger}' (u16, i16, u32, i32, f32 olabilir)"),
        }
    }
}

/// Okunacak tek bir değer: adı, ilk register adresi, tipi ve çarpanı.
#[derive(Debug, Clone, PartialEq)]
pub struct Alan {
    pub ad: String,
    pub register: u16,
    pub tip: VeriTipi,
    /// Ham değer bu sayı ile çarpılır. Ör. cihaz gerilimi 0.1 V çözünürlükle
    /// tutuyorsa çarpan 0.1 olur.
    pub carpan: f64,
}

impl Alan {
    /// Bu alanın kapladığı son register'dan bir sonraki adres.
    pub fn bitis(&self) -> u32 {
        self.register as u32 + self.tip.register_sayisi() as u32
    }

    /// Okunan register bloğundan bu alanın değerini hesaplar.
    ///
    /// `blok`, `blok_baslangici` adresinden itibaren okunmuş register'lardır.
    /// Dilim (`&[u16]`) alıyoruz çünkü veriyi kopyalamaya ya da sahiplenmeye
    /// ihtiyacımız yok; sadece okuyoruz. Rust'ta "ödünç alma" (borrowing) budur.
    pub fn coz(&self, blok: &[u16], blok_baslangici: u16, ters_kelime: bool) -> Result<f64> {
        let adet = self.tip.register_sayisi() as usize;
        let parca = self
            .register
            .checked_sub(blok_baslangici)
            .and_then(|fark| blok.get(fark as usize..fark as usize + adet))
            .with_context(|| format!("'{}' alanı için register okunmadı", self.ad))?;

        let ham = match self.tip {
            VeriTipi::U16 => parca[0] as f64,
            VeriTipi::I16 => parca[0] as i16 as f64,
            VeriTipi::U32 => iki_registeri_birlestir(parca, ters_kelime) as f64,
            VeriTipi::I32 => iki_registeri_birlestir(parca, ters_kelime) as i32 as f64,
            VeriTipi::F32 => f32::from_bits(iki_registeri_birlestir(parca, ters_kelime)) as f64,
        };
        Ok(ham * self.carpan)
    }
}

/// İki 16 bitlik register'ı tek bir 32 bitlik sayıya birleştirir.
///
/// Modbus standardı 32 bitlik değerlerin hangi sırayla yazılacağını tanımlamaz.
/// Çoğu cihaz önce yüksek kelimeyi (high word) gönderir, bazıları tersini yapar.
/// `ters_kelime` bu farkı karşılamak içindir.
fn iki_registeri_birlestir(parca: &[u16], ters_kelime: bool) -> u32 {
    let (yuksek, dusuk) = if ters_kelime {
        (parca[1], parca[0])
    } else {
        (parca[0], parca[1])
    };
    ((yuksek as u32) << 16) | dusuk as u32
}

/// Komut satırındaki `ad:register:tip:carpan` biçimini okur.
/// Örnek: `gerilim:0:u16:0.1` veya `enerji:4:u32:1`.
/// Tip ve çarpan yazılmazsa `u16` ve `1` kabul edilir.
impl FromStr for Alan {
    type Err = anyhow::Error;

    fn from_str(metin: &str) -> Result<Self> {
        let parcalar: Vec<&str> = metin.split(':').collect();
        if parcalar.len() < 2 || parcalar.len() > 4 {
            bail!("alan tanımı '{metin}' geçersiz; beklenen biçim ad:register[:tip[:carpan]]");
        }
        let ad = parcalar[0].trim();
        if ad.is_empty() {
            bail!("alan tanımı '{metin}' içinde ad boş");
        }
        let register = parcalar[1]
            .trim()
            .parse::<u16>()
            .with_context(|| format!("'{metin}' içindeki register adresi sayı değil"))?;
        let tip = match parcalar.get(2) {
            Some(t) => t.trim().parse()?,
            None => VeriTipi::U16,
        };
        let carpan = match parcalar.get(3) {
            Some(c) => c
                .trim()
                .parse::<f64>()
                .with_context(|| format!("'{metin}' içindeki çarpan sayı değil"))?,
            None => 1.0,
        };
        Ok(Alan {
            ad: ad.to_string(),
            register,
            tip,
            carpan,
        })
    }
}

/// `--baslangic`, `--adet` gibi basit parametrelerden alan listesi üretir.
/// Bütün alanlar aynı tipte ve ardışık olur. İsim verilmezse `r<adres>` kullanılır.
pub fn ardisik_alanlar(
    baslangic: u16,
    adet: u16,
    tip: VeriTipi,
    carpan: f64,
    adlar: &[String],
) -> Result<Vec<Alan>> {
    if adet == 0 {
        bail!("--adet en az 1 olmalı");
    }
    let genislik = tip.register_sayisi();
    let mut alanlar = Vec::with_capacity(adet as usize);
    for sira in 0..adet {
        let register = baslangic as u32 + sira as u32 * genislik as u32;
        if register + genislik as u32 > 65536 {
            bail!("register adresi 65535'i aşıyor");
        }
        let register = register as u16;
        let ad = adlar
            .get(sira as usize)
            .cloned()
            .unwrap_or_else(|| format!("r{register}"));
        alanlar.push(Alan {
            ad,
            register,
            tip,
            carpan,
        });
    }
    Ok(alanlar)
}

#[cfg(test)]
mod testler {
    use super::*;

    #[test]
    fn alan_tanimi_tam_bicimde_okunur() {
        let alan: Alan = "gerilim:10:i16:0.1".parse().unwrap();
        assert_eq!(alan.ad, "gerilim");
        assert_eq!(alan.register, 10);
        assert_eq!(alan.tip, VeriTipi::I16);
        assert_eq!(alan.carpan, 0.1);
    }

    #[test]
    fn alan_tanimi_varsayilanlarla_okunur() {
        let alan: Alan = "durum:7".parse().unwrap();
        assert_eq!(alan.tip, VeriTipi::U16);
        assert_eq!(alan.carpan, 1.0);
    }

    #[test]
    fn hatali_alan_tanimlari_reddedilir() {
        assert!("".parse::<Alan>().is_err());
        assert!("gerilim".parse::<Alan>().is_err());
        assert!("gerilim:abc".parse::<Alan>().is_err());
        assert!("gerilim:1:u64".parse::<Alan>().is_err());
        assert!(":1".parse::<Alan>().is_err());
    }

    #[test]
    fn u16_ve_i16_cozulur() {
        let blok = [2304u16, 0xFFFF];
        let gerilim: Alan = "gerilim:100:u16:0.1".parse().unwrap();
        let sicaklik: Alan = "sicaklik:101:i16".parse().unwrap();
        assert!((gerilim.coz(&blok, 100, false).unwrap() - 230.4).abs() < 1e-9);
        assert_eq!(sicaklik.coz(&blok, 100, false).unwrap(), -1.0);
    }

    #[test]
    fn otuz_iki_bit_kelime_sirasina_gore_cozulur() {
        // 0x0001_0002 = 65538
        let blok = [0x0001u16, 0x0002];
        let enerji: Alan = "enerji:0:u32".parse().unwrap();
        assert_eq!(enerji.coz(&blok, 0, false).unwrap(), 65538.0);
        // Ters sırada 0x0002_0001 = 131073
        assert_eq!(enerji.coz(&blok, 0, true).unwrap(), 131073.0);
    }

    #[test]
    fn f32_cozulur() {
        let bitler = 0.95f32.to_bits();
        let blok = [(bitler >> 16) as u16, bitler as u16];
        let alan: Alan = "guc_faktoru:0:f32".parse().unwrap();
        assert!((alan.coz(&blok, 0, false).unwrap() - 0.95).abs() < 1e-6);
    }

    #[test]
    fn eksik_blok_hata_verir() {
        let alan: Alan = "enerji:0:u32".parse().unwrap();
        assert!(alan.coz(&[1], 0, false).is_err());
    }

    #[test]
    fn ardisik_alanlar_tip_genisligine_gore_dizilir() {
        let adlar = vec!["a".to_string()];
        let alanlar = ardisik_alanlar(10, 3, VeriTipi::U32, 1.0, &adlar).unwrap();
        let registerlar: Vec<u16> = alanlar.iter().map(|a| a.register).collect();
        assert_eq!(registerlar, vec![10, 12, 14]);
        assert_eq!(alanlar[0].ad, "a");
        assert_eq!(alanlar[1].ad, "r12");
    }
}
