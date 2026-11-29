//! Gerçek cihaz olmadan deneme yapabilmek için sahte bir Modbus TCP sunucusu.
//!
//! Sunucu, basit bir enerji sayacı gibi davranır. Register haritası:
//!
//! | register | anlam                  | tip | çarpan |
//! |----------|------------------------|-----|--------|
//! | 0        | gerilim (V)            | u16 | 0.1    |
//! | 1        | akım (A)               | u16 | 0.01   |
//! | 2        | frekans (Hz)           | u16 | 0.01   |
//! | 3        | aktif güç (W)          | u16 | 1      |
//! | 4-5      | toplam enerji (Wh)     | u32 | 1      |
//! | 6-7      | güç faktörü            | f32 | 1      |
//!
//! Diğer register'lar sıfırdır ve istemci tarafından yazılabilir.

use std::future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::TcpListener;
use tokio_modbus::server::tcp::{accept_tcp_connection, Server};
use tokio_modbus::{ExceptionCode, Request, Response};

/// Register'ların ortak deposu.
///
/// `Arc` (Atomic Reference Counted): aynı veriyi birden fazla sahibin
/// paylaşmasını sağlar. Her bağlanan istemci ve sayacı canlandıran görev bu
/// deponun bir `Arc` kopyasını tutar; veri kopyalanmaz, sadece sayaç artar.
///
/// `Mutex`: Aynı anda tek bir görevin veriye erişmesini garanti eder. Rust,
/// paylaşılan veriyi kilitsiz değiştirmeye derleme aşamasında izin vermez;
/// veri yarışları (data race) bu sayede baştan engellenir.
///
/// Burada `tokio::sync::Mutex` yerine `std::sync::Mutex` kullanıyoruz çünkü
/// kilidi tuttuğumuz sürede hiçbir `.await` yok; kilit çok kısa süre tutuluyor.
pub type RegisterDeposu = Arc<Mutex<Vec<u16>>>;

pub const REGISTER_SAYISI: usize = 256;

pub fn yeni_depo() -> RegisterDeposu {
    Arc::new(Mutex::new(vec![0; REGISTER_SAYISI]))
}

/// Her bağlantı için oluşturulan Modbus servisi. Sadece depoya bir referans tutar.
struct SayacServisi {
    depo: RegisterDeposu,
}

impl tokio_modbus::server::Service for SayacServisi {
    type Request = Request<'static>;
    type Response = Response;
    type Exception = ExceptionCode;
    // Cevabı hemen hesaplayabildiğimiz için beklemesi olmayan, "hazır" bir future döndürüyoruz.
    type Future = future::Ready<Result<Response, ExceptionCode>>;

    fn call(&self, istek: Self::Request) -> Self::Future {
        future::ready(self.istegi_isle(istek))
    }
}

impl SayacServisi {
    fn istegi_isle(&self, istek: Request<'static>) -> Result<Response, ExceptionCode> {
        // Kilit zehirlenmişse (başka bir görev kilit tutarken panik yaptıysa) cihaz arızası döndür.
        let mut registerlar = self
            .depo
            .lock()
            .map_err(|_| ExceptionCode::ServerDeviceFailure)?;
        match istek {
            Request::ReadHoldingRegisters(adres, adet) => {
                let aralik = gecerli_aralik(adres, adet, registerlar.len())?;
                Ok(Response::ReadHoldingRegisters(registerlar[aralik].to_vec()))
            }
            Request::WriteSingleRegister(adres, deger) => {
                let aralik = gecerli_aralik(adres, 1, registerlar.len())?;
                registerlar[aralik.start] = deger;
                Ok(Response::WriteSingleRegister(adres, deger))
            }
            Request::WriteMultipleRegisters(adres, degerler) => {
                let aralik = gecerli_aralik(adres, degerler.len() as u16, registerlar.len())?;
                registerlar[aralik].copy_from_slice(&degerler);
                Ok(Response::WriteMultipleRegisters(
                    adres,
                    degerler.len() as u16,
                ))
            }
            _ => Err(ExceptionCode::IllegalFunction),
        }
    }
}

/// İstenen register aralığı depo içinde mi? Değilse Modbus'ın "geçersiz adres" istisnası.
fn gecerli_aralik(
    adres: u16,
    adet: u16,
    toplam: usize,
) -> Result<std::ops::Range<usize>, ExceptionCode> {
    let baslangic = adres as usize;
    let bitis = baslangic + adet as usize;
    if adet == 0 || bitis > toplam {
        return Err(ExceptionCode::IllegalDataAddress);
    }
    Ok(baslangic..bitis)
}

/// Verilen dinleyici üzerinde Modbus sunucusunu çalıştırır. Sonsuza kadar sürer.
///
/// Dinleyiciyi dışarıdan almamızın nedeni testlerdir: test `127.0.0.1:0` adresine
/// bağlanıp işletim sisteminin boş bir port seçmesini sağlar, sonra o portu öğrenir.
pub async fn sunucuyu_calistir(dinleyici: TcpListener, depo: RegisterDeposu) -> Result<()> {
    let sunucu = Server::new(dinleyici);

    // Her yeni bağlantı için çağrılan kapanış (closure). `move` ile depoyu
    // içine alır; her bağlantıda `Arc::clone` ile ucuz bir kopya verir.
    let yeni_servis = move |_istemci: SocketAddr| {
        Ok(Some(SayacServisi {
            depo: Arc::clone(&depo),
        }))
    };
    let baglanti_geldi = |akis, istemci_adresi| {
        let yeni_servis = yeni_servis.clone();
        async move { accept_tcp_connection(akis, istemci_adresi, yeni_servis) }
    };
    let isleme_hatasi = |hata| eprintln!("istemci hatası: {hata}");

    sunucu
        .serve(&baglanti_geldi, isleme_hatasi)
        .await
        .context("Modbus sunucusu durdu")?;
    Ok(())
}

/// Sayaç değerlerini zamanla değiştirerek gerçek bir cihaz gibi davranmasını sağlar.
/// `saniye` başlangıçtan bu yana geçen süredir.
pub fn sayac_degerlerini_guncelle(depo: &RegisterDeposu, saniye: f64, enerji_wh: f64) {
    // Gerilim 230 V civarında yavaşça dalgalansın, akım yük değişimi gibi oynasın.
    let gerilim = 230.0 + 4.0 * (saniye / 7.0).sin();
    let akim = 8.0 + 3.0 * (saniye / 3.0).sin() + 0.5 * (saniye * 1.7).cos();
    let frekans = 50.0 + 0.05 * (saniye / 5.0).sin();
    let guc_faktoru = 0.92 + 0.03 * (saniye / 11.0).sin();
    let guc = gerilim * akim * guc_faktoru;

    let enerji = enerji_wh as u32;
    let guc_faktoru_bitleri = (guc_faktoru as f32).to_bits();

    if let Ok(mut registerlar) = depo.lock() {
        registerlar[0] = (gerilim * 10.0).round() as u16;
        registerlar[1] = (akim * 100.0).round() as u16;
        registerlar[2] = (frekans * 100.0).round() as u16;
        registerlar[3] = guc.round() as u16;
        registerlar[4] = (enerji >> 16) as u16;
        registerlar[5] = enerji as u16;
        registerlar[6] = (guc_faktoru_bitleri >> 16) as u16;
        registerlar[7] = guc_faktoru_bitleri as u16;
    }
}

/// `sahaoku simule sunucu` komutu: sunucuyu ve sayaç canlandırmasını birlikte çalıştırır.
pub async fn enerji_sayaci_simule_et(dinleme_adresi: &str) -> Result<()> {
    let dinleyici = TcpListener::bind(dinleme_adresi)
        .await
        .with_context(|| format!("{dinleme_adresi} dinlenemedi"))?;
    eprintln!(
        "sahte enerji sayacı {} adresinde dinliyor (Ctrl+C ile durdurun)",
        dinleyici.local_addr()?
    );

    let depo = yeni_depo();
    sayac_degerlerini_guncelle(&depo, 0.0, 125_000.0);

    // Canlandırma ayrı bir tokio görevinde (task) çalışır. Görevler iş
    // parçacığından çok daha hafiftir; binlercesi aynı anda çalışabilir.
    let canlandirma_deposu = Arc::clone(&depo);
    tokio::spawn(async move {
        let baslangic = tokio::time::Instant::now();
        let mut enerji_wh = 125_000.0;
        let mut zamanlayici = tokio::time::interval(Duration::from_millis(200));
        loop {
            zamanlayici.tick().await;
            let saniye = baslangic.elapsed().as_secs_f64();
            // 200 ms'de tüketilen enerji: güç (W) * süre (saat). Gösterim için 60 kat hızlı.
            let anlik_guc = 230.0 * 8.0 * 0.92;
            enerji_wh += anlik_guc * (0.2 / 3600.0) * 60.0;
            sayac_degerlerini_guncelle(&canlandirma_deposu, saniye, enerji_wh);
        }
    });

    tokio::select! {
        sonuc = sunucuyu_calistir(dinleyici, depo) => sonuc,
        _ = tokio::signal::ctrl_c() => {
            eprintln!("simülatör durduruldu");
            Ok(())
        }
    }
}

#[cfg(test)]
mod testler {
    use super::*;

    #[test]
    fn gecersiz_aralik_istisna_dondurur() {
        assert_eq!(gecerli_aralik(0, 10, 256), Ok(0..10));
        assert_eq!(
            gecerli_aralik(250, 10, 256),
            Err(ExceptionCode::IllegalDataAddress)
        );
        assert_eq!(
            gecerli_aralik(0, 0, 256),
            Err(ExceptionCode::IllegalDataAddress)
        );
    }

    #[test]
    fn servis_okuma_ve_yazma_yapar() {
        let servis = SayacServisi { depo: yeni_depo() };
        let yazma = servis.istegi_isle(Request::WriteMultipleRegisters(10, vec![7, 8].into()));
        assert_eq!(yazma, Ok(Response::WriteMultipleRegisters(10, 2)));
        let okuma = servis.istegi_isle(Request::ReadHoldingRegisters(10, 3));
        assert_eq!(okuma, Ok(Response::ReadHoldingRegisters(vec![7, 8, 0])));
        let desteklenmeyen = servis.istegi_isle(Request::ReadCoils(0, 1));
        assert_eq!(desteklenmeyen, Err(ExceptionCode::IllegalFunction));
    }

    #[test]
    fn sayac_degerleri_makul_araliktadir() {
        let depo = yeni_depo();
        sayac_degerlerini_guncelle(&depo, 12.3, 70_000.0);
        let registerlar = depo.lock().unwrap();
        let gerilim = registerlar[0] as f64 / 10.0;
        assert!((225.0..=235.0).contains(&gerilim));
        let enerji = ((registerlar[4] as u32) << 16) | registerlar[5] as u32;
        assert_eq!(enerji, 70_000);
    }
}
