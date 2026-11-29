//! Modbus TCP ile cihazdan periyodik okuma yapan kısım.
//!
//! Burada `async` kod kullanıyoruz. Ağ işlemleri çoğu zaman beklemekle geçer:
//! istek gönderilir, cihazın cevabı beklenir. `async/await` sayesinde bu
//! bekleme sırasında iş parçacığı (thread) boşa kilitlenmez; tokio çalışma
//! zamanı (runtime) o sırada başka işleri (ör. Ctrl+C sinyalini dinlemek)
//! yürütebilir.

use std::io::Write;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _, Result};
use chrono::{Local, SecondsFormat};
use tokio::time::{timeout, MissedTickBehavior};
use tokio_modbus::client::{Context, Reader};
use tokio_modbus::Slave;

use crate::alan::Alan;

/// Modbus standardına göre tek istekte en fazla 125 register okunabilir.
const TEK_ISTEKTE_EN_FAZLA_REGISTER: u32 = 125;

/// İki alan arasında bu kadar ya da daha az boş register varsa tek istekte
/// birlikte okunur. Boşluk büyükse ayrı istek atılır; çünkü bazı cihazlar
/// tanımsız register'lar istendiğinde hata döndürür.
const BIRLESTIRILEBILIR_BOSLUK: u32 = 8;

/// Çıktının biçimi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum CiktiBicimi {
    /// Her değer için bir satır: zaman,cihaz,kanal,deger
    Csv,
    /// Her okuma için tek satırlık JSON nesnesi (JSON Lines)
    Json,
}

/// `sahaoku modbus` komutunun bütün ayarları.
#[derive(Debug, Clone)]
pub struct OkumaAyarlari {
    /// `ip:port` ya da `ad:port`, ör. `192.168.1.50:502`
    pub adres: String,
    /// Modbus birim (slave) numarası
    pub birim: u8,
    pub alanlar: Vec<Alan>,
    pub aralik: Duration,
    /// Kaç okuma denemesi yapılacağı; 0 ise Ctrl+C'ye kadar devam eder
    pub tekrar: u64,
    pub zaman_asimi: Duration,
    pub bicim: CiktiBicimi,
    /// Çıktıdaki `cihaz` sütununa yazılacak isim
    pub cihaz_adi: String,
    pub ters_kelime: bool,
}

/// Tek istekte okunacak ardışık register aralığı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterBlogu {
    pub baslangic: u16,
    pub adet: u16,
}

/// Alanları mümkün olduğunca az sayıda Modbus isteğiyle okunacak bloklara ayırır.
pub fn bloklara_ayir(alanlar: &[Alan]) -> Vec<RegisterBlogu> {
    // Sıralamak için referansların bir kopyasını alıyoruz; asıl listeye dokunmuyoruz.
    let mut sirali: Vec<&Alan> = alanlar.iter().collect();
    sirali.sort_by_key(|alan| alan.register);

    let mut bloklar: Vec<RegisterBlogu> = Vec::new();
    for alan in sirali {
        if let Some(son) = bloklar.last_mut() {
            let son_bitis = son.baslangic as u32 + son.adet as u32;
            let yeni_bitis = son_bitis.max(alan.bitis());
            let bosluk_kucuk = alan.register as u32 <= son_bitis + BIRLESTIRILEBILIR_BOSLUK;
            let sigar = yeni_bitis - son.baslangic as u32 <= TEK_ISTEKTE_EN_FAZLA_REGISTER;
            if bosluk_kucuk && sigar {
                son.adet = (yeni_bitis - son.baslangic as u32) as u16;
                continue;
            }
        }
        bloklar.push(RegisterBlogu {
            baslangic: alan.register,
            adet: alan.tip.register_sayisi(),
        });
    }
    bloklar
}

/// Adresi çözümler (ör. docker-compose içindeki `simulator:5502`) ve bağlanır.
pub async fn baglan(adres: &str, birim: u8) -> Result<Context> {
    let soket_adresi: SocketAddr = tokio::net::lookup_host(adres)
        .await
        .with_context(|| format!("'{adres}' adresi çözümlenemedi"))?
        .next()
        .ok_or_else(|| anyhow!("'{adres}' için IP adresi bulunamadı"))?;
    let baglanti = tokio_modbus::client::tcp::connect_slave(soket_adresi, Slave(birim))
        .await
        .with_context(|| format!("{soket_adresi} adresine bağlanılamadı"))?;
    Ok(baglanti)
}

/// Bütün alanları okur ve `(ad, değer)` listesi döndürür. Sıra, alanların
/// komut satırında verildiği sıradır.
///
/// `&mut Context`: bağlantıyı değiştirerek (istek gönderip cevap okuyarak)
/// kullanacağımız için değiştirilebilir ödünç alıyoruz. Bağlantının sahibi
/// çağıran taraf olmaya devam eder, böylece bir sonraki okumada aynı bağlantı
/// yeniden kullanılır.
pub async fn alanlari_oku(
    baglanti: &mut Context,
    alanlar: &[Alan],
    ters_kelime: bool,
) -> Result<Vec<(String, f64)>> {
    let mut okunan_bloklar: Vec<(RegisterBlogu, Vec<u16>)> = Vec::new();
    for blok in bloklara_ayir(alanlar) {
        // tokio-modbus iki katmanlı sonuç döndürür: dıştaki ağ/protokol hatası,
        // içteki ise cihazın gönderdiği Modbus istisnası (ör. geçersiz adres).
        let registerlar = baglanti
            .read_holding_registers(blok.baslangic, blok.adet)
            .await
            .context("Modbus isteği başarısız")?
            .map_err(|istisna| {
                anyhow!(
                    "cihaz {} adresinden {} register okurken istisna döndü: {istisna:?}",
                    blok.baslangic,
                    blok.adet
                )
            })?;
        if registerlar.len() != blok.adet as usize {
            bail!(
                "cihaz {} register yerine {} register döndürdü",
                blok.adet,
                registerlar.len()
            );
        }
        okunan_bloklar.push((blok, registerlar));
    }

    let mut degerler = Vec::with_capacity(alanlar.len());
    for alan in alanlar {
        let (blok, registerlar) = okunan_bloklar
            .iter()
            .find(|(blok, _)| {
                alan.register >= blok.baslangic
                    && alan.bitis() <= blok.baslangic as u32 + blok.adet as u32
            })
            .ok_or_else(|| anyhow!("'{}' alanı hiçbir bloğa düşmedi", alan.ad))?;
        let deger = alan.coz(registerlar, blok.baslangic, ters_kelime)?;
        degerler.push((alan.ad.clone(), deger));
    }
    Ok(degerler)
}

/// Okunan değerleri seçilen biçimde yazar.
///
/// Rust'ın `enum` tipi her varyantın kendi verisini taşımasına izin verir:
/// CSV modunda bir CSV yazıcısı ve "başlık yazıldı mı" bilgisi, JSON modunda
/// ise sadece hedefin kendisi tutulur. Geçersiz bir durum (ör. JSON modunda
/// CSV başlığı) tip seviyesinde ifade edilemez.
pub enum CiktiYazici<W: Write> {
    Csv {
        // CSV yazıcısı kendi içinde büyük bir tampon taşır. `Box` ile onu
        // yığına (heap) koyuyoruz ki enum'un kendisi küçük kalsın.
        yazici: Box<csv::Writer<W>>,
        baslik_yazildi: bool,
    },
    Json(W),
}

impl<W: Write> CiktiYazici<W> {
    pub fn new(hedef: W, bicim: CiktiBicimi) -> Self {
        match bicim {
            CiktiBicimi::Csv => CiktiYazici::Csv {
                yazici: Box::new(csv::Writer::from_writer(hedef)),
                baslik_yazildi: false,
            },
            CiktiBicimi::Json => CiktiYazici::Json(hedef),
        }
    }

    pub fn yaz(&mut self, zaman: &str, cihaz: &str, degerler: &[(String, f64)]) -> Result<()> {
        match self {
            CiktiYazici::Csv {
                yazici,
                baslik_yazildi,
            } => {
                if !*baslik_yazildi {
                    yazici.write_record(["zaman", "cihaz", "kanal", "deger"])?;
                    *baslik_yazildi = true;
                }
                for (kanal, deger) in degerler {
                    let deger_metni = yuvarla(*deger).to_string();
                    yazici.write_record([zaman, cihaz, kanal.as_str(), deger_metni.as_str()])?;
                }
                // Her okumadan sonra boşaltıyoruz ki çıktı bir boruya (pipe) ya da
                // dosyaya verilirken satırlar beklemeden görünsün.
                yazici.flush()?;
            }
            CiktiYazici::Json(hedef) => {
                let mut deger_nesnesi = serde_json::Map::new();
                for (kanal, deger) in degerler {
                    deger_nesnesi.insert(kanal.clone(), yuvarla(*deger).into());
                }
                let satir = serde_json::json!({
                    "zaman": zaman,
                    "cihaz": cihaz,
                    "degerler": deger_nesnesi,
                });
                serde_json::to_writer(&mut *hedef, &satir)?;
                hedef.write_all(b"\n")?;
                hedef.flush()?;
            }
        }
        Ok(())
    }
}

/// 2304 * 0.1 işlemi 230.40000000000003 verebilir (kayan nokta sayıların
/// ikili tabanda tam gösterilememesi). Çıktıyı okunaklı tutmak için 6 basamağa yuvarlıyoruz.
fn yuvarla(deger: f64) -> f64 {
    (deger * 1_000_000.0).round() / 1_000_000.0
}

/// `sahaoku modbus` komutunun ana döngüsü.
///
/// Bağlantı koparsa program çökmez: hata stderr'e yazılır ve bir sonraki
/// aralıkta yeniden bağlanmayı dener. Sahadaki cihazlarda kısa kopmalar olağandır.
pub async fn calistir<W: Write>(ayarlar: &OkumaAyarlari, hedef: W) -> Result<()> {
    if ayarlar.alanlar.is_empty() {
        bail!("okunacak alan yok");
    }
    let mut yazici = CiktiYazici::new(hedef, ayarlar.bicim);

    let mut zamanlayici = tokio::time::interval(ayarlar.aralik);
    // Bir okuma uzun sürerse kaçırılan tıkları üst üste çalıştırmak yerine atla.
    zamanlayici.set_missed_tick_behavior(MissedTickBehavior::Skip);

    // Ctrl+C sinyalini döngü boyunca tek bir future ile dinliyoruz. `pin!`
    // makrosu bu future'ı bellekte sabitler; böylece `select!` içinde her
    // turda `&mut` ile tekrar tekrar beklenebilir.
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);

    // Bağlantı ya var ya yok: `Option` bunu tip seviyesinde ifade eder.
    let mut baglanti: Option<Context> = None;
    let mut deneme_sayisi: u64 = 0;
    let mut basarili_okuma: u64 = 0;

    loop {
        tokio::select! {
            _ = &mut ctrl_c => {
                eprintln!("durduruldu");
                break;
            }
            _ = zamanlayici.tick() => {}
        }
        deneme_sayisi += 1;

        if baglanti.is_none() {
            match timeout(ayarlar.zaman_asimi, baglan(&ayarlar.adres, ayarlar.birim)).await {
                Ok(Ok(yeni)) => baglanti = Some(yeni),
                Ok(Err(hata)) => eprintln!("bağlantı hatası: {hata:#}"),
                Err(_) => eprintln!("bağlantı zaman aşımı: {}", ayarlar.adres),
            }
        }

        if let Some(aktif) = baglanti.as_mut() {
            let sonuc = timeout(
                ayarlar.zaman_asimi,
                alanlari_oku(aktif, &ayarlar.alanlar, ayarlar.ters_kelime),
            )
            .await;
            match sonuc {
                Ok(Ok(degerler)) => {
                    let zaman = Local::now().to_rfc3339_opts(SecondsFormat::Millis, false);
                    yazici.yaz(&zaman, &ayarlar.cihaz_adi, &degerler)?;
                    basarili_okuma += 1;
                }
                Ok(Err(hata)) => {
                    eprintln!("okuma hatası: {hata:#}");
                    // Bağlantıyı bırakıyoruz; bir sonraki turda yeniden kurulur.
                    baglanti = None;
                }
                Err(_) => {
                    eprintln!("okuma zaman aşımı");
                    baglanti = None;
                }
            }
        }

        if ayarlar.tekrar > 0 && deneme_sayisi >= ayarlar.tekrar {
            break;
        }
    }

    if basarili_okuma == 0 && deneme_sayisi > 0 {
        bail!("{deneme_sayisi} denemede hiç okuma yapılamadı");
    }
    Ok(())
}

#[cfg(test)]
mod testler {
    use super::*;

    fn alan(metin: &str) -> Alan {
        metin.parse().unwrap()
    }

    #[test]
    fn yakin_alanlar_tek_blokta_birlesir() {
        let alanlar = vec![alan("a:0"), alan("b:1"), alan("c:4:u32")];
        assert_eq!(
            bloklara_ayir(&alanlar),
            vec![RegisterBlogu {
                baslangic: 0,
                adet: 6
            }]
        );
    }

    #[test]
    fn uzak_alanlar_ayri_bloklara_ayrilir() {
        let alanlar = vec![alan("b:1000"), alan("a:0")];
        assert_eq!(
            bloklara_ayir(&alanlar),
            vec![
                RegisterBlogu {
                    baslangic: 0,
                    adet: 1
                },
                RegisterBlogu {
                    baslangic: 1000,
                    adet: 1
                },
            ]
        );
    }

    #[test]
    fn bir_blok_125_registeri_gecmez() {
        let alanlar: Vec<Alan> = (0..130).map(|i| alan(&format!("r{i}:{i}"))).collect();
        let bloklar = bloklara_ayir(&alanlar);
        assert_eq!(bloklar.len(), 2);
        assert_eq!(bloklar[0].adet, 125);
        assert_eq!(
            bloklar[1],
            RegisterBlogu {
                baslangic: 125,
                adet: 5
            }
        );
    }

    #[test]
    fn csv_ciktisi_baslikla_ve_uzun_bicimde_yazilir() {
        let mut tampon = Vec::new();
        {
            let mut yazici = CiktiYazici::new(&mut tampon, CiktiBicimi::Csv);
            let degerler = vec![("gerilim".to_string(), 230.4), ("akim".to_string(), 5.12)];
            yazici
                .yaz("2026-01-01T00:00:00.000+03:00", "sayac1", &degerler)
                .unwrap();
            yazici
                .yaz("2026-01-01T00:00:01.000+03:00", "sayac1", &degerler[..1])
                .unwrap();
        }
        let metin = String::from_utf8(tampon).unwrap();
        assert_eq!(
            metin,
            "zaman,cihaz,kanal,deger\n\
             2026-01-01T00:00:00.000+03:00,sayac1,gerilim,230.4\n\
             2026-01-01T00:00:00.000+03:00,sayac1,akim,5.12\n\
             2026-01-01T00:00:01.000+03:00,sayac1,gerilim,230.4\n"
        );
    }

    #[test]
    fn json_ciktisi_alan_sirasini_korur() {
        let mut tampon = Vec::new();
        {
            let mut yazici = CiktiYazici::new(&mut tampon, CiktiBicimi::Json);
            let degerler = vec![("z".to_string(), 1.0), ("a".to_string(), 2.5)];
            yazici.yaz("t", "sayac1", &degerler).unwrap();
        }
        let metin = String::from_utf8(tampon).unwrap();
        assert_eq!(
            metin,
            "{\"zaman\":\"t\",\"cihaz\":\"sayac1\",\"degerler\":{\"z\":1.0,\"a\":2.5}}\n"
        );
    }
}
