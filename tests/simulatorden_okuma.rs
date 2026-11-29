//! Entegrasyon testleri: gerçek bir TCP soketi üzerinden simülatöre bağlanıp
//! okuyucunun uçtan uca çalıştığını doğrular.

use std::time::Duration;

use sahaoku::alan::Alan;
use sahaoku::okuyucu::{self, CiktiBicimi, OkumaAyarlari};
use sahaoku::ornek_csv::{ornek_csv_uret, CsvUretimAyarlari};
use sahaoku::ozet::{ozet_cikar, Esikler, OzetAyarlari};
use sahaoku::simulator;
use tokio::net::TcpListener;

/// Simülatörü rastgele boş bir portta arka planda başlatır ve adresini döndürür.
async fn simulatoru_baslat() -> (String, simulator::RegisterDeposu) {
    // Port 0: "boş herhangi bir port ver" demektir; testler paralel çalışınca çakışmaz.
    let dinleyici = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let adres = dinleyici.local_addr().unwrap().to_string();
    let depo = simulator::yeni_depo();
    tokio::spawn(simulator::sunucuyu_calistir(dinleyici, depo.clone()));
    (adres, depo)
}

fn alanlar(tanimlar: &[&str]) -> Vec<Alan> {
    tanimlar.iter().map(|t| t.parse().unwrap()).collect()
}

#[tokio::test]
async fn enerji_sayaci_degerleri_olceklenerek_okunur() {
    let (adres, depo) = simulatoru_baslat().await;
    simulator::sayac_degerlerini_guncelle(&depo, 0.0, 125_000.0);

    let mut baglanti = okuyucu::baglan(&adres, 1).await.unwrap();
    let degerler = okuyucu::alanlari_oku(
        &mut baglanti,
        &alanlar(&[
            "gerilim:0:u16:0.1",
            "frekans:2:u16:0.01",
            "enerji:4:u32",
            "guc_faktoru:6:f32",
        ]),
        false,
    )
    .await
    .unwrap();

    let adlar: Vec<&str> = degerler.iter().map(|(ad, _)| ad.as_str()).collect();
    assert_eq!(adlar, vec!["gerilim", "frekans", "enerji", "guc_faktoru"]);
    // saniye = 0 iken simülatör tam olarak bu değerleri üretir.
    assert!((degerler[0].1 - 230.0).abs() < 1e-9);
    assert!((degerler[1].1 - 50.0).abs() < 1e-9);
    assert_eq!(degerler[2].1, 125_000.0);
    assert!((degerler[3].1 - 0.92).abs() < 1e-6);
}

#[tokio::test]
async fn uzak_registerlar_ayri_isteklerle_okunur() {
    let (adres, depo) = simulatoru_baslat().await;
    {
        let mut registerlar = depo.lock().unwrap();
        registerlar[10] = 0xFFFE; // i16 olarak -2
        registerlar[200] = 1234;
    }
    let mut baglanti = okuyucu::baglan(&adres, 1).await.unwrap();
    let degerler = okuyucu::alanlari_oku(
        &mut baglanti,
        &alanlar(&["sicaklik:10:i16:0.5", "sayac:200"]),
        false,
    )
    .await
    .unwrap();
    assert_eq!(degerler[0].1, -1.0);
    assert_eq!(degerler[1].1, 1234.0);
}

#[tokio::test]
async fn gecersiz_adres_hata_olarak_doner() {
    let (adres, _depo) = simulatoru_baslat().await;
    let mut baglanti = okuyucu::baglan(&adres, 1).await.unwrap();
    let sonuc = okuyucu::alanlari_oku(&mut baglanti, &alanlar(&["yok:5000"]), false).await;
    let hata = sonuc.unwrap_err().to_string();
    assert!(hata.contains("istisna"), "beklenmeyen hata: {hata}");
}

#[tokio::test]
async fn okuma_dongusu_csv_uretir_ve_ozet_bunu_okuyabilir() {
    let (adres, depo) = simulatoru_baslat().await;
    simulator::sayac_degerlerini_guncelle(&depo, 0.0, 1_000.0);

    let ayarlar = OkumaAyarlari {
        adres,
        birim: 1,
        alanlar: alanlar(&["gerilim:0:u16:0.1", "akim:1:u16:0.01"]),
        aralik: Duration::from_millis(20),
        tekrar: 3,
        zaman_asimi: Duration::from_secs(2),
        bicim: CiktiBicimi::Csv,
        cihaz_adi: "sayac1".into(),
        ters_kelime: false,
    };
    let mut cikti = Vec::new();
    okuyucu::calistir(&ayarlar, &mut cikti).await.unwrap();

    let metin = String::from_utf8(cikti.clone()).unwrap();
    // 1 başlık + 3 okuma * 2 kanal
    assert_eq!(metin.lines().count(), 7, "çıktı:\n{metin}");

    // Okuyucunun çıktısı doğrudan özet komutuna verilebilmeli.
    let ozet_ayarlari = OzetAyarlari {
        grup_sutunlari: vec!["cihaz".into(), "kanal".into()],
        ..OzetAyarlari::default()
    };
    let sonuc = ozet_cikar(cikti.as_slice(), &ozet_ayarlari).unwrap();
    assert_eq!(sonuc.gruplar.len(), 2);
    let (ad, gerilim) = &sonuc.gruplar[1];
    assert_eq!(ad, "sayac1/gerilim");
    assert_eq!(gerilim.adet, 3);
    assert!((gerilim.ortalama() - 230.0).abs() < 1e-9);
}

#[tokio::test]
async fn ulasilamayan_cihazda_dongu_hata_ile_biter() {
    // Bir portu açıp hemen kapatarak kimsenin dinlemediği bir adres elde ediyoruz.
    let dinleyici = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let adres = dinleyici.local_addr().unwrap().to_string();
    drop(dinleyici);

    let ayarlar = OkumaAyarlari {
        adres,
        birim: 1,
        alanlar: alanlar(&["a:0"]),
        aralik: Duration::from_millis(10),
        tekrar: 2,
        zaman_asimi: Duration::from_millis(500),
        bicim: CiktiBicimi::Json,
        cihaz_adi: "yok".into(),
        ters_kelime: false,
    };
    let hata = okuyucu::calistir(&ayarlar, Vec::new()).await.unwrap_err();
    assert!(hata.to_string().contains("hiç okuma yapılamadı"));
}

#[test]
fn uretilen_buyuk_csv_ozetlenir() {
    let uretim = CsvUretimAyarlari {
        satir_sayisi: 200_000,
        cihaz_sayisi: 7,
        tohum: 7,
        sicrama_orani: 0.01,
    };
    let mut csv = Vec::new();
    ornek_csv_uret(&uretim, &mut csv).unwrap();

    let ayarlar = OzetAyarlari {
        esikler: Esikler {
            ust: Some(245.0),
            alt: Some(210.0),
        },
        ..OzetAyarlari::default()
    };
    let sonuc = ozet_cikar(csv.as_slice(), &ayarlar).unwrap();
    assert_eq!(sonuc.okunan_satir, 200_000);
    assert_eq!(sonuc.atlanan_satir, 0);
    assert_eq!(sonuc.gruplar.len(), 7);
    let toplam_adet: u64 = sonuc.gruplar.iter().map(|(_, i)| i.adet).sum();
    assert_eq!(toplam_adet, 200_000);
    let toplam_asim: u64 = sonuc
        .gruplar
        .iter()
        .map(|(_, i)| i.ust_esik_asimi + i.alt_esik_asimi)
        .sum();
    assert!(toplam_asim > 0, "sıçramalar eşik aşımı olarak sayılmalı");
}
