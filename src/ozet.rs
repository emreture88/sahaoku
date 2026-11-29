//! Büyük CSV ölçüm dosyalarını akış halinde (streaming) özetler.
//!
//! Neden akış halinde?
//!
//! Sahadan toplanan ölçüm dosyaları kolayca milyonlarca satıra, gigabaytlarca
//! boyuta ulaşır. Dosyanın tamamını belleğe alıp (ör. `Vec<Olcum>`) sonra
//! hesaplamak, bellek ihtiyacını dosya boyutuyla birlikte büyütür: 5 GB'lık bir
//! dosya, küçük bir sunucuda ya da bir endüstriyel bilgisayarda programı
//! çökertir.
//!
//! Burada her satırı okuyup hemen ilgili cihazın istatistiğine işliyor, sonra
//! satırı unutuyoruz. Bellekte yalnızca şunlar durur:
//!   - tek bir satırlık okuma tamponu (her satırda yeniden kullanılır),
//!   - cihaz başına küçük, sabit boyutlu bir `Istatistik` yapısı.
//!
//! Yani bellek kullanımı satır sayısına değil, **cihaz sayısına** bağlıdır.
//! 10 bin satır da olsa 100 milyon satır da olsa, 50 cihaz için aynı bellek
//! kullanılır. Ortalamayı da bütün değerleri saklamadan, toplam ve adetten
//! hesaplıyoruz.

use std::collections::HashMap;
use std::io::{Read, Write};

use anyhow::{bail, Context, Result};
use serde::Serialize;

/// Bir grubun (genellikle bir cihazın) özet istatistiği.
/// Boyutu sabittir: kaç ölçüm görülürse görülsün birkaç sayıdan ibarettir.
#[derive(Debug, Clone, PartialEq)]
pub struct Istatistik {
    pub adet: u64,
    pub min: f64,
    pub max: f64,
    pub toplam: f64,
    /// Üst eşiğin üzerinde kalan ölçüm sayısı
    pub ust_esik_asimi: u64,
    /// Alt eşiğin altında kalan ölçüm sayısı
    pub alt_esik_asimi: u64,
}

impl Istatistik {
    fn yeni() -> Self {
        Istatistik {
            adet: 0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            toplam: 0.0,
            ust_esik_asimi: 0,
            alt_esik_asimi: 0,
        }
    }

    fn ekle(&mut self, deger: f64, esikler: &Esikler) {
        self.adet += 1;
        self.toplam += deger;
        self.min = self.min.min(deger);
        self.max = self.max.max(deger);
        if esikler.ust.is_some_and(|ust| deger > ust) {
            self.ust_esik_asimi += 1;
        }
        if esikler.alt.is_some_and(|alt| deger < alt) {
            self.alt_esik_asimi += 1;
        }
    }

    pub fn ortalama(&self) -> f64 {
        if self.adet == 0 {
            0.0
        } else {
            self.toplam / self.adet as f64
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Esikler {
    pub ust: Option<f64>,
    pub alt: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct OzetAyarlari {
    /// Gruplamada kullanılacak sütunlar, ör. `["cihaz"]` ya da `["cihaz", "kanal"]`
    pub grup_sutunlari: Vec<String>,
    pub deger_sutunu: String,
    pub esikler: Esikler,
    pub ayirici: u8,
}

impl Default for OzetAyarlari {
    fn default() -> Self {
        OzetAyarlari {
            grup_sutunlari: vec!["cihaz".to_string()],
            deger_sutunu: "deger".to_string(),
            esikler: Esikler::default(),
            ayirici: b',',
        }
    }
}

#[derive(Debug, Clone)]
pub struct OzetSonucu {
    /// Grup anahtarına göre sıralı istatistikler
    pub gruplar: Vec<(String, Istatistik)>,
    pub okunan_satir: u64,
    /// Değeri sayıya çevrilemeyen ya da eksik sütunlu satırlar
    pub atlanan_satir: u64,
}

/// Okunabilir her kaynaktan (dosya, standart girdi, bellekteki bayt dizisi)
/// özet çıkarır.
///
/// `R: Read` jenerik parametresi sayesinde aynı fonksiyonu hem gerçek dosyayla
/// hem de testlerde bellekteki küçük bir metinle kullanabiliyoruz.
pub fn ozet_cikar<R: Read>(kaynak: R, ayarlar: &OzetAyarlari) -> Result<OzetSonucu> {
    // csv::Reader kendi içinde tamponlu okuma yapar (BufReader gibi), yani
    // diskten küçük parçalar halinde okur; dosyanın tamamını asla yüklemez.
    let mut okuyucu = csv::ReaderBuilder::new()
        .delimiter(ayarlar.ayirici)
        .flexible(true)
        .from_reader(kaynak);

    let basliklar = okuyucu.headers().context("CSV başlığı okunamadı")?.clone();
    let sutun_sirasi = |ad: &str| -> Result<usize> {
        match basliklar.iter().position(|baslik| baslik.trim() == ad) {
            Some(sira) => Ok(sira),
            None => bail!(
                "'{ad}' sütunu bulunamadı. Mevcut sütunlar: {}",
                basliklar.iter().collect::<Vec<_>>().join(", ")
            ),
        }
    };
    let grup_siralari: Vec<usize> = ayarlar
        .grup_sutunlari
        .iter()
        .map(|ad| sutun_sirasi(ad))
        .collect::<Result<_>>()?;
    let deger_sirasi = sutun_sirasi(&ayarlar.deger_sutunu)?;

    let mut gruplar: HashMap<String, Istatistik> = HashMap::new();
    let mut okunan_satir: u64 = 0;
    let mut atlanan_satir: u64 = 0;

    // Aşağıdaki iki değişken döngünün dışında bir kez oluşturulur ve her satırda
    // yeniden kullanılır. `read_record` yeni bir satır için bellek ayırmak yerine
    // var olan tamponun üzerine yazar. Milyonlarca satırda bu fark belirgindir.
    let mut satir = csv::StringRecord::new();
    let mut anahtar = String::new();

    while okuyucu
        .read_record(&mut satir)
        .context("CSV okunurken hata")?
    {
        okunan_satir += 1;

        let deger = match satir
            .get(deger_sirasi)
            .map(|metin| metin.trim().parse::<f64>())
        {
            Some(Ok(deger)) if deger.is_finite() => deger,
            _ => {
                atlanan_satir += 1;
                continue;
            }
        };

        anahtar.clear();
        let mut eksik_sutun = false;
        for (indeks, &sira) in grup_siralari.iter().enumerate() {
            match satir.get(sira) {
                Some(parca) => {
                    if indeks > 0 {
                        anahtar.push('/');
                    }
                    anahtar.push_str(parca.trim());
                }
                None => eksik_sutun = true,
            }
        }
        if eksik_sutun {
            atlanan_satir += 1;
            continue;
        }

        // Önce `get_mut` ile arıyoruz: grup zaten varsa yeni String oluşturmayız.
        // `entry(anahtar.clone())` yazsaydık her satırda bir kopya oluşurdu.
        match gruplar.get_mut(anahtar.as_str()) {
            Some(istatistik) => istatistik.ekle(deger, &ayarlar.esikler),
            None => {
                let mut istatistik = Istatistik::yeni();
                istatistik.ekle(deger, &ayarlar.esikler);
                gruplar.insert(anahtar.clone(), istatistik);
            }
        }
    }

    // HashMap'in sırası rastgeledir; okunaklı ve tekrarlanabilir çıktı için sıralıyoruz.
    // `into_iter` HashMap'in sahipliğini alır, böylece anahtarları kopyalamadan taşırız.
    let mut sirali: Vec<(String, Istatistik)> = gruplar.into_iter().collect();
    sirali.sort_by(|a, b| a.0.cmp(&b.0));

    Ok(OzetSonucu {
        gruplar: sirali,
        okunan_satir,
        atlanan_satir,
    })
}

/// Özeti hizalı bir tablo olarak yazar.
pub fn tablo_yaz<W: Write>(sonuc: &OzetSonucu, esikler: &Esikler, mut hedef: W) -> Result<()> {
    let grup_genisligi = sonuc
        .gruplar
        .iter()
        .map(|(ad, _)| ad.chars().count())
        .max()
        .unwrap_or(0)
        .max("grup".len());

    write!(
        hedef,
        "{:<g$}  {:>10}  {:>12}  {:>12}  {:>12}",
        "grup",
        "adet",
        "min",
        "max",
        "ortalama",
        g = grup_genisligi
    )?;
    if esikler.ust.is_some() {
        write!(hedef, "  {:>10}", "ust_asim")?;
    }
    if esikler.alt.is_some() {
        write!(hedef, "  {:>10}", "alt_asim")?;
    }
    writeln!(hedef)?;

    for (ad, istatistik) in &sonuc.gruplar {
        write!(
            hedef,
            "{:<g$}  {:>10}  {:>12.3}  {:>12.3}  {:>12.3}",
            ad,
            istatistik.adet,
            istatistik.min,
            istatistik.max,
            istatistik.ortalama(),
            g = grup_genisligi
        )?;
        if esikler.ust.is_some() {
            write!(hedef, "  {:>10}", istatistik.ust_esik_asimi)?;
        }
        if esikler.alt.is_some() {
            write!(hedef, "  {:>10}", istatistik.alt_esik_asimi)?;
        }
        writeln!(hedef)?;
    }
    writeln!(
        hedef,
        "\n{} satır okundu, {} satır atlandı, {} grup",
        sonuc.okunan_satir,
        sonuc.atlanan_satir,
        sonuc.gruplar.len()
    )?;
    Ok(())
}

/// Özeti her grup için bir JSON satırı olarak yazar.
pub fn json_yaz<W: Write>(sonuc: &OzetSonucu, mut hedef: W) -> Result<()> {
    #[derive(Serialize)]
    struct GrupSatiri<'a> {
        grup: &'a str,
        adet: u64,
        min: f64,
        max: f64,
        ortalama: f64,
        ust_esik_asimi: u64,
        alt_esik_asimi: u64,
    }

    for (ad, istatistik) in &sonuc.gruplar {
        let satir = GrupSatiri {
            grup: ad,
            adet: istatistik.adet,
            min: istatistik.min,
            max: istatistik.max,
            ortalama: istatistik.ortalama(),
            ust_esik_asimi: istatistik.ust_esik_asimi,
            alt_esik_asimi: istatistik.alt_esik_asimi,
        };
        serde_json::to_writer(&mut hedef, &satir)?;
        writeln!(hedef)?;
    }
    Ok(())
}

#[cfg(test)]
mod testler {
    use super::*;

    const ORNEK: &str = "\
zaman,cihaz,kanal,deger
t1,sayac-b,gerilim,230
t1,sayac-a,gerilim,220
t2,sayac-a,gerilim,240
t2,sayac-b,gerilim,250
t3,sayac-a,gerilim,bozuk
t3,sayac-a,akim,5
";

    fn ozet(ayarlar: &OzetAyarlari) -> OzetSonucu {
        ozet_cikar(ORNEK.as_bytes(), ayarlar).unwrap()
    }

    #[test]
    fn cihaz_bazinda_istatistik_hesaplanir() {
        let sonuc = ozet(&OzetAyarlari::default());
        assert_eq!(sonuc.okunan_satir, 6);
        assert_eq!(sonuc.atlanan_satir, 1);

        let (ad, a) = &sonuc.gruplar[0];
        assert_eq!(ad, "sayac-a");
        assert_eq!(a.adet, 3);
        assert_eq!(a.min, 5.0);
        assert_eq!(a.max, 240.0);
        assert!((a.ortalama() - 155.0).abs() < 1e-9);

        let (ad, b) = &sonuc.gruplar[1];
        assert_eq!(ad, "sayac-b");
        assert_eq!(b.adet, 2);
        assert_eq!(b.ortalama(), 240.0);
    }

    #[test]
    fn esik_asimlari_sayilir() {
        let ayarlar = OzetAyarlari {
            esikler: Esikler {
                ust: Some(235.0),
                alt: Some(225.0),
            },
            ..OzetAyarlari::default()
        };
        let sonuc = ozet(&ayarlar);
        let a = &sonuc.gruplar[0].1;
        assert_eq!(a.ust_esik_asimi, 1); // 240
        assert_eq!(a.alt_esik_asimi, 2); // 220 ve 5
        let b = &sonuc.gruplar[1].1;
        assert_eq!(b.ust_esik_asimi, 1); // 250
        assert_eq!(b.alt_esik_asimi, 0);
    }

    #[test]
    fn birden_fazla_sutunla_gruplanabilir() {
        let ayarlar = OzetAyarlari {
            grup_sutunlari: vec!["cihaz".into(), "kanal".into()],
            ..OzetAyarlari::default()
        };
        let sonuc = ozet(&ayarlar);
        let adlar: Vec<&str> = sonuc.gruplar.iter().map(|(ad, _)| ad.as_str()).collect();
        assert_eq!(
            adlar,
            vec!["sayac-a/akim", "sayac-a/gerilim", "sayac-b/gerilim"]
        );
    }

    #[test]
    fn olmayan_sutun_anlasilir_hata_verir() {
        let ayarlar = OzetAyarlari {
            deger_sutunu: "olcum".into(),
            ..OzetAyarlari::default()
        };
        let hata = ozet_cikar(ORNEK.as_bytes(), &ayarlar).unwrap_err();
        assert!(hata.to_string().contains("'olcum' sütunu bulunamadı"));
    }

    #[test]
    fn noktali_virgul_ayirici_desteklenir() {
        let metin = "cihaz;deger\nx;1\nx;3\n";
        let ayarlar = OzetAyarlari {
            ayirici: b';',
            ..OzetAyarlari::default()
        };
        let sonuc = ozet_cikar(metin.as_bytes(), &ayarlar).unwrap();
        assert_eq!(sonuc.gruplar[0].1.ortalama(), 2.0);
    }

    #[test]
    fn tablo_ciktisi_esik_sutunlarini_icerir() {
        let esikler = Esikler {
            ust: Some(235.0),
            alt: None,
        };
        let ayarlar = OzetAyarlari {
            esikler,
            ..OzetAyarlari::default()
        };
        let sonuc = ozet(&ayarlar);
        let mut tampon = Vec::new();
        tablo_yaz(&sonuc, &esikler, &mut tampon).unwrap();
        let metin = String::from_utf8(tampon).unwrap();
        assert!(metin.contains("ust_asim"));
        assert!(!metin.contains("alt_asim"));
        assert!(metin.contains("6 satır okundu, 1 satır atlandı, 2 grup"));
    }
}
