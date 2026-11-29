//! Komut satırı arayüzü. Burada yalnızca argümanlar okunur ve kütüphanedeki
//! ilgili fonksiyon çağrılır.

use std::fs::File;
use std::io::{self, BufWriter, Read};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};

use sahaoku::alan::{ardisik_alanlar, Alan, VeriTipi};
use sahaoku::okuyucu::{self, CiktiBicimi, OkumaAyarlari};
use sahaoku::ornek_csv::{ornek_csv_uret, CsvUretimAyarlari};
use sahaoku::ozet::{self, Esikler, OzetAyarlari};
use sahaoku::simulator;

/// Saha verisi okuyucu: Modbus TCP cihazlarından veri okur, büyük ölçüm
/// dosyalarını özetler ve test için sahte cihaz çalıştırır.
#[derive(Parser)]
#[command(name = "sahaoku", version, about)]
struct Arguman {
    #[command(subcommand)]
    komut: Komut,
}

#[derive(Subcommand)]
enum Komut {
    /// Modbus TCP ile holding register okur
    Modbus(ModbusArgumanlari),
    /// Büyük bir CSV ölçüm dosyasını akış halinde özetler
    Ozet(OzetArgumanlari),
    /// Sahte Modbus sunucusu başlatır ya da örnek CSV üretir
    #[command(subcommand)]
    Simule(SimuleKomutu),
}

#[derive(Args)]
struct ModbusArgumanlari {
    /// Cihaz adresi (ip:port ya da ad:port)
    #[arg(short, long, default_value = "127.0.0.1:502")]
    adres: String,

    /// Modbus birim (slave) numarası
    #[arg(short, long, default_value_t = 1)]
    birim: u8,

    /// İlk register adresi (0 tabanlı)
    #[arg(short = 's', long, default_value_t = 0)]
    baslangic: u16,

    /// Okunacak değer sayısı
    #[arg(short = 'n', long, default_value_t = 1)]
    adet: u16,

    /// Değerlerin tipi
    #[arg(short, long, default_value = "u16")]
    tip: VeriTipi,

    /// Ham değerin çarpılacağı sayı (ör. 0.1)
    #[arg(short, long, default_value_t = 1.0)]
    carpan: f64,

    /// Değer adları, virgülle ayrılmış (ör. gerilim,akim)
    #[arg(long, value_delimiter = ',')]
    adlar: Vec<String>,

    /// Ayrıntılı alan tanımı: ad:register:tip:carpan. Tekrarlanabilir.
    /// Verilirse --baslangic, --adet, --tip, --carpan ve --adlar yok sayılır.
    #[arg(long = "alan")]
    alanlar: Vec<Alan>,

    /// Okumalar arasındaki süre (ör. 500ms, 1s, 1m)
    #[arg(short = 'i', long, default_value = "1s", value_parser = humantime::parse_duration)]
    aralik: Duration,

    /// Kaç okuma yapılacağı; 0 ise Ctrl+C'ye kadar sürer
    #[arg(short = 'r', long, default_value_t = 0)]
    tekrar: u64,

    /// Bağlantı ve okuma için zaman aşımı
    #[arg(long, default_value = "3s", value_parser = humantime::parse_duration)]
    zaman_asimi: Duration,

    /// Çıktı biçimi
    #[arg(short = 'f', long, value_enum, default_value_t = CiktiBicimi::Csv)]
    bicim: CiktiBicimi,

    /// Çıktıdaki cihaz adı (verilmezse adres kullanılır)
    #[arg(long)]
    cihaz_adi: Option<String>,

    /// 32 bitlik değerlerde önce düşük kelimeyi oku
    #[arg(long)]
    ters_kelime: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum OzetBicimi {
    Tablo,
    Json,
}

#[derive(Args)]
struct OzetArgumanlari {
    /// CSV dosyası; '-' verilirse standart girdiden okunur
    dosya: PathBuf,

    /// Gruplanacak sütun. Tekrarlanırsa birlikte gruplanır (ör. --grup cihaz --grup kanal)
    #[arg(short, long = "grup", default_value = "cihaz")]
    grup_sutunlari: Vec<String>,

    /// Sayısal değerin bulunduğu sütun
    #[arg(short, long = "deger", default_value = "deger")]
    deger_sutunu: String,

    /// Bu değerin üzerindeki ölçümleri say
    #[arg(long)]
    ust_esik: Option<f64>,

    /// Bu değerin altındaki ölçümleri say
    #[arg(long)]
    alt_esik: Option<f64>,

    /// Sütun ayırıcı karakter
    #[arg(long, default_value_t = ',')]
    ayirici: char,

    /// Çıktı biçimi
    #[arg(short = 'f', long, value_enum, default_value_t = OzetBicimi::Tablo)]
    bicim: OzetBicimi,
}

#[derive(Subcommand)]
enum SimuleKomutu {
    /// Sahte bir enerji sayacı gibi davranan Modbus TCP sunucusu başlatır
    Sunucu {
        /// Dinlenecek adres
        #[arg(short, long, default_value = "127.0.0.1:5502")]
        dinle: String,
    },
    /// Örnek ölçüm CSV dosyası üretir
    Csv {
        /// Üretilecek satır sayısı
        #[arg(short = 'n', long, default_value_t = 1_000_000)]
        satir: u64,

        /// Cihaz sayısı
        #[arg(short, long, default_value_t = 20)]
        cihaz: u32,

        /// Çıktı dosyası; verilmezse standart çıktıya yazılır
        #[arg(short = 'o', long)]
        cikti: Option<PathBuf>,

        /// Sözde rastgele üretecin tohumu
        #[arg(long, default_value_t = 42)]
        tohum: u64,
    },
}

// `#[tokio::main]` makrosu, normal `main` fonksiyonunu tokio çalışma zamanını
// başlatan bir koda dönüştürür. Böylece `main` içinde `.await` kullanabiliriz.
#[tokio::main]
async fn main() -> Result<()> {
    let arguman = Arguman::parse();
    match arguman.komut {
        Komut::Modbus(a) => modbus_komutu(a).await,
        Komut::Ozet(a) => ozet_komutu(a),
        Komut::Simule(SimuleKomutu::Sunucu { dinle }) => {
            simulator::enerji_sayaci_simule_et(&dinle).await
        }
        Komut::Simule(SimuleKomutu::Csv {
            satir,
            cihaz,
            cikti,
            tohum,
        }) => csv_uret_komutu(satir, cihaz, cikti, tohum),
    }
}

async fn modbus_komutu(a: ModbusArgumanlari) -> Result<()> {
    let alanlar = if a.alanlar.is_empty() {
        ardisik_alanlar(a.baslangic, a.adet, a.tip, a.carpan, &a.adlar)?
    } else {
        a.alanlar
    };
    let ayarlar = OkumaAyarlari {
        cihaz_adi: a.cihaz_adi.unwrap_or_else(|| a.adres.clone()),
        adres: a.adres,
        birim: a.birim,
        alanlar,
        aralik: a.aralik,
        tekrar: a.tekrar,
        zaman_asimi: a.zaman_asimi,
        bicim: a.bicim,
        ters_kelime: a.ters_kelime,
    };
    okuyucu::calistir(&ayarlar, io::stdout().lock()).await
}

fn ozet_komutu(a: OzetArgumanlari) -> Result<()> {
    if !a.ayirici.is_ascii() {
        bail!("ayırıcı tek baytlık (ASCII) bir karakter olmalı");
    }
    let esikler = Esikler {
        ust: a.ust_esik,
        alt: a.alt_esik,
    };
    let ayarlar = OzetAyarlari {
        grup_sutunlari: a.grup_sutunlari,
        deger_sutunu: a.deger_sutunu,
        esikler,
        ayirici: a.ayirici as u8,
    };

    // `Box<dyn Read>`: dosya da standart girdi de `Read` özelliğini (trait)
    // taşır ama farklı tiplerdir. Kutu (Box) içine alarak ikisini aynı
    // değişkende tutabiliyoruz.
    let kaynak: Box<dyn Read> = if a.dosya.as_os_str() == "-" {
        Box::new(io::stdin().lock())
    } else {
        let dosya =
            File::open(&a.dosya).with_context(|| format!("{} açılamadı", a.dosya.display()))?;
        Box::new(dosya)
    };

    let sonuc = ozet::ozet_cikar(kaynak, &ayarlar)?;
    let cikti = io::stdout().lock();
    match a.bicim {
        OzetBicimi::Tablo => ozet::tablo_yaz(&sonuc, &esikler, cikti),
        OzetBicimi::Json => ozet::json_yaz(&sonuc, cikti),
    }
}

fn csv_uret_komutu(satir: u64, cihaz: u32, cikti: Option<PathBuf>, tohum: u64) -> Result<()> {
    let ayarlar = CsvUretimAyarlari {
        satir_sayisi: satir,
        cihaz_sayisi: cihaz,
        tohum,
        sicrama_orani: 0.002,
    };
    match cikti {
        Some(yol) => {
            let dosya =
                File::create(&yol).with_context(|| format!("{} oluşturulamadı", yol.display()))?;
            ornek_csv_uret(&ayarlar, BufWriter::new(dosya))?;
            eprintln!("{satir} satır {} dosyasına yazıldı", yol.display());
        }
        None => {
            ornek_csv_uret(&ayarlar, BufWriter::new(io::stdout().lock()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod testler {
    use super::*;
    use clap::CommandFactory;

    /// clap, çakışan kısa seçenekler gibi tanım hatalarını burada yakalar.
    #[test]
    fn komut_satiri_tanimi_gecerli() {
        Arguman::command().debug_assert();
    }
}
