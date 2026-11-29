# sahaoku

Sahadaki cihazlardan veri okumak ve biriken ölçüm dosyalarına hızlıca bakmak için yazdığım küçük bir komut satırı aracı. Rust ile yazıldı, tek bir ikili dosya olarak çalışır.

Üç komutu var:

- `sahaoku modbus` Modbus TCP üzerinden bir cihazın holding register'larını belirli aralıklarla okur, ölçekler ve CSV ya da JSON satırları olarak yazar. Enerji analizörü, sayaç, PLC gibi cihazlar için.
- `sahaoku ozet` milyonlarca satırlık bir CSV ölçüm dosyasını baştan sona bir kez okuyup cihaz bazında adet, min, max, ortalama ve eşik aşımlarını çıkarır. Dosya ne kadar büyük olursa olsun bellek kullanımı birkaç megabaytta kalır.
- `sahaoku simule` elde gerçek cihaz yokken denemek için sahte bir enerji sayacı (Modbus TCP sunucusu) başlatır ya da örnek ölçüm dosyası üretir.

## Hızlıca denemek

Bilgisayarda Rust kurulu olmasına gerek yok, Docker yeterli:

```
docker compose up --build
```

Bu komut dört konteyner çalıştırır: sahte sayaç, ona bağlanıp 10 kez okuyan okuyucu, 2 milyon satırlık örnek dosya üreten bir adım ve o dosyayı özetleyen bir adım. Okuyucunun çıktısı şuna benzer:

```
{"zaman":"2026-11-29T22:43:20.646+00:00","cihaz":"sayac-1","degerler":{"gerilim":231.5,"akim":10.14,"frekans":50.02,"guc":2177.0,"enerji":125078.0,"guc_faktoru":0.927028}}
```

Özet adımı da şöyle bir tablo basar:

```
grup             adet           min           max      ortalama    ust_asim    alt_asim
cihaz-003      100000       197.300       258.300       230.345         103         106
cihaz-004      100000       194.400       255.100       227.244          80         107
...
2000000 satır okundu, 0 satır atlandı, 20 grup
```

Sahte sayaç çalışmaya devam eder ve bilgisayarın `15502` portundan da erişilebilir. Kapatmak için `Ctrl+C`, ardından `docker compose down -v`.

## Derleme

Rust kuruluysa:

```
cargo build --release
cargo test
```

Rust kurmadan, Docker içinde:

```
docker run --rm -v "$PWD":/app -w /app rust:1.90-slim-bookworm cargo test
```

## Modbus okuma

En basit hali, bir başlangıç adresinden itibaren ardışık register okumaktır:

```
sahaoku modbus --adres 192.168.1.50:502 --birim 1 --baslangic 0 --adet 4 --carpan 0.1 --aralik 5s
```

Gerçek bir enerji analizöründe değerlerin tipi ve çarpanı genelde farklıdır: gerilim 0.1 V çözünürlükle tek register'da, toplam enerji ise iki register'a yayılmış 32 bitlik bir sayıdır. Bunun için her değeri `--alan ad:register:tip:carpan` biçiminde ayrı ayrı tanımlayabilirsiniz:

```
sahaoku modbus --adres 127.0.0.1:5502 --cihaz-adi sayac-1 \
  --alan gerilim:0:u16:0.1 \
  --alan akim:1:u16:0.01 \
  --alan enerji:4:u32 \
  --alan guc_faktoru:6:f32 \
  --aralik 1s --bicim json
```

Desteklenen tipler `u16`, `i16`, `u32`, `i32` ve `f32`. 32 bitlik değerlerde cihazınız önce düşük kelimeyi gönderiyorsa `--ters-kelime` ekleyin. Register adresleri 0 tabanlıdır; dokümanında 40001 yazan bir cihaz için genelde 0 yazmanız gerekir.

Birbirine yakın alanlar tek bir Modbus isteğinde okunur, aralarında büyük boşluk varsa ayrı istek atılır. Bağlantı koparsa program kapanmaz, hatayı stderr'e yazar ve bir sonraki turda yeniden bağlanır. `--tekrar 0` (varsayılan) `Ctrl+C`'ye kadar okumaya devam eder.

CSV çıktısı her değer için bir satırdır (`zaman,cihaz,kanal,deger`). Bu biçim doğrudan `ozet` komutuna verilebilir:

```
sahaoku modbus --adres 127.0.0.1:5502 --alan gerilim:0:u16:0.1 --tekrar 3600 > olcumler.csv
sahaoku ozet olcumler.csv --grup cihaz --grup kanal --ust-esik 240 --alt-esik 220
```

## Büyük dosyaları özetlemek

```
sahaoku ozet olcumler.csv --ust-esik 245 --alt-esik 210
sahaoku ozet olcumler.csv --deger sicaklik --grup makine --bicim json
cat olcumler.csv | sahaoku ozet -
```

Sütun adları `--grup` ve `--deger` ile değiştirilebilir, `;` ile ayrılmış dosyalar için `--ayirici ';'` kullanılır. Değeri sayıya çevrilemeyen satırlar atlanır ve sonda kaç satırın atlandığı yazılır.

Bu komutta dikkat ettiğim şey belleğin sabit kalması. Dosyayı önce bir listeye yükleyip sonra hesaplamak küçük dosyalarda sorun çıkarmaz, ama sahadan gelen ölçüm dosyaları kolayca gigabaytlara çıkar ve böyle bir yaklaşım küçük bir sunucuda ya da endüstriyel bilgisayarda programı çökertir. Burada her satır okunur, ait olduğu cihazın sayaçlarına (adet, toplam, min, max, eşik aşımı) işlenir ve unutulur. Satır tamponu her satırda yeniden kullanılır. Bellekte sadece cihaz başına birkaç sayı durur, yani bellek ihtiyacı satır sayısına değil cihaz sayısına bağlıdır.

Kendi makinemde Docker içinde ölçtüğüm değerler (20 cihaz):

```
100 bin satır,  4 MB   -> tepe bellek 2.6 MB
5 milyon satır, 215 MB -> tepe bellek 2.9 MB, yaklaşık 0.6 saniye
```

Ayrıntılar `src/ozet.rs` içindeki açıklamalarda.

## Simülatör

```
sahaoku simule sunucu --dinle 127.0.0.1:5502
sahaoku simule csv --satir 5000000 --cihaz 20 --cikti olcumler.csv
```

Sahte sayaç değerleri zamanla değiştirir. Register haritası:

| register | değer         | tip | çarpan |
|----------|---------------|-----|--------|
| 0        | gerilim (V)   | u16 | 0.1    |
| 1        | akım (A)      | u16 | 0.01   |
| 2        | frekans (Hz)  | u16 | 0.01   |
| 3        | aktif güç (W) | u16 | 1      |
| 4-5      | enerji (Wh)   | u32 | 1      |
| 6-7      | güç faktörü   | f32 | 1      |

Toplam 256 register vardır, geri kalanlar sıfırdır ve yazılabilir. CSV üretici aynı tohumla her seferinde aynı dosyayı üretir; değerlerin küçük bir kısmı eşik aşımlarını görebilmek için bilerek sıçratılır.

## Kod yapısı

```
src/main.rs        komut satırı argümanları (clap)
src/alan.rs        alan tanımı ve register'ların sayıya çevrilmesi
src/okuyucu.rs     Modbus bağlantısı, okuma döngüsü, CSV/JSON çıktısı
src/ozet.rs        akış halinde CSV özeti
src/simulator.rs   sahte Modbus sunucusu
src/ornek_csv.rs   örnek ölçüm dosyası üretici
tests/             simülatöre gerçek TCP bağlantısıyla bağlanan entegrasyon testleri
```

Kullanılan başlıca kütüphaneler: `tokio`, `tokio-modbus`, `clap`, `csv`, `serde_json`, `anyhow`.

MIT lisansıyla dağıtılır.
