//! `sahaoku ozet` komutunu denemek için örnek ölçüm dosyası üretir.
//!
//! Üretilen dosya `sahaoku modbus --bicim csv` çıktısıyla aynı sütunlara sahiptir:
//! `zaman,cihaz,kanal,deger`. Satırlar tek tek yazılır, hiçbiri bellekte
//! biriktirilmez; böylece milyonlarca satırlık dosya da sabit bellekle üretilir.

use std::io::Write;

use anyhow::Result;
use chrono::{DateTime, Duration, SecondsFormat, Utc};

/// Dış bir crate eklemeden, tekrarlanabilir sözde rastgele sayılar üretir.
/// (xorshift64: birkaç bit kaydırma ve XOR işlemiyle çalışan basit bir üreteç.)
/// Aynı tohum (seed) her seferinde aynı dosyayı üretir; bu, testlerde işe yarar.
struct SozdeRastgele(u64);

impl SozdeRastgele {
    fn yeni(tohum: u64) -> Self {
        // Sıfır tohum xorshift'i sonsuza kadar sıfırda bırakır, bunu engelliyoruz.
        SozdeRastgele(tohum.max(1))
    }

    fn sonraki(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// 0.0 ile 1.0 arasında bir sayı.
    fn ondalik(&mut self) -> f64 {
        (self.sonraki() >> 11) as f64 / (1u64 << 53) as f64
    }
}

pub struct CsvUretimAyarlari {
    pub satir_sayisi: u64,
    pub cihaz_sayisi: u32,
    pub tohum: u64,
    /// Değerlerin yaklaşık yüzde kaçı ani sıçrama (eşik aşımı) olsun
    pub sicrama_orani: f64,
}

/// Örnek ölçüm satırlarını hedefe yazar ve yazılan satır sayısını döndürür.
///
/// Hedef `impl Write` olduğu için dosya, standart çıktı ya da testteki bir
/// `Vec<u8>` olabilir. Dosyaya yazarken çağıran taraf `BufWriter` kullanmalıdır;
/// aksi halde her satır ayrı bir sistem çağrısı olur ve çok yavaşlar.
pub fn ornek_csv_uret<W: Write>(ayarlar: &CsvUretimAyarlari, mut hedef: W) -> Result<u64> {
    let mut rastgele = SozdeRastgele::yeni(ayarlar.tohum);
    let cihaz_sayisi = ayarlar.cihaz_sayisi.max(1);

    // Her cihazın kendine özgü bir taban gerilimi olsun ki özet anlamlı görünsün.
    let tabanlar: Vec<f64> = (0..cihaz_sayisi)
        .map(|_| 226.0 + rastgele.ondalik() * 8.0)
        .collect();

    let baslangic: DateTime<Utc> = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
    let mut zaman_metni = String::new();

    writeln!(hedef, "zaman,cihaz,kanal,deger")?;
    for sira in 0..ayarlar.satir_sayisi {
        let cihaz_no = (sira % cihaz_sayisi as u64) as u32;
        // Bütün cihazlar bir tur ölçüm verdiğinde zaman bir saniye ilerler.
        if cihaz_no == 0 {
            let saniye = (sira / cihaz_sayisi as u64) as i64;
            zaman_metni =
                (baslangic + Duration::seconds(saniye)).to_rfc3339_opts(SecondsFormat::Secs, true);
        }

        let mut gerilim = tabanlar[cihaz_no as usize] + (rastgele.ondalik() - 0.5) * 6.0;
        if rastgele.ondalik() < ayarlar.sicrama_orani {
            // Ani yükselme ya da düşme: eşik aşımlarını görmek için.
            gerilim += if rastgele.ondalik() < 0.5 {
                25.0
            } else {
                -30.0
            };
        }

        writeln!(
            hedef,
            "{},cihaz-{:03},gerilim,{:.1}",
            zaman_metni,
            cihaz_no + 1,
            gerilim
        )?;
    }
    hedef.flush()?;
    Ok(ayarlar.satir_sayisi)
}

#[cfg(test)]
mod testler {
    use super::*;

    fn ayarlar(satir: u64) -> CsvUretimAyarlari {
        CsvUretimAyarlari {
            satir_sayisi: satir,
            cihaz_sayisi: 3,
            tohum: 42,
            sicrama_orani: 0.01,
        }
    }

    #[test]
    fn istenen_sayida_satir_uretilir() {
        let mut tampon = Vec::new();
        ornek_csv_uret(&ayarlar(10), &mut tampon).unwrap();
        let metin = String::from_utf8(tampon).unwrap();
        let satirlar: Vec<&str> = metin.lines().collect();
        assert_eq!(satirlar.len(), 11);
        assert_eq!(satirlar[0], "zaman,cihaz,kanal,deger");
        assert!(satirlar[1].starts_with("2026-01-01T00:00:00Z,cihaz-001,gerilim,"));
        assert!(satirlar[4].starts_with("2026-01-01T00:00:01Z,cihaz-001,gerilim,"));
    }

    #[test]
    fn ayni_tohum_ayni_dosyayi_uretir() {
        let mut birinci = Vec::new();
        let mut ikinci = Vec::new();
        ornek_csv_uret(&ayarlar(50), &mut birinci).unwrap();
        ornek_csv_uret(&ayarlar(50), &mut ikinci).unwrap();
        assert_eq!(birinci, ikinci);
    }
}
