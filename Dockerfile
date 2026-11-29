# Derleme aşaması: Rust araç zinciriyle sürüm (release) derlemesi yapılır.
FROM rust:1.90-slim-bookworm AS derleme
WORKDIR /kaynak

# Önce yalnızca bağımlılıkları derliyoruz. Kaynak kod değiştiğinde bu katman
# önbellekten gelir ve bağımlılıklar tekrar derlenmez.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
    && echo 'fn main() {}' > src/main.rs \
    && touch src/lib.rs \
    && cargo build --release --locked \
    && rm -rf src

COPY src ./src
RUN touch src/main.rs src/lib.rs && cargo build --release --locked \
    && mkdir /bos-veri

# Çalışma aşaması: sadece ikili dosya ve glibc içeren küçük bir imaj.
# Kabuk (shell) ve paket yöneticisi yoktur, root olmayan kullanıcıyla çalışır.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=derleme /kaynak/target/release/sahaoku /usr/local/bin/sahaoku
# /veri klasörü, compose içindeki adlandırılmış birimin (volume) yazılabilir olması için.
COPY --from=derleme --chown=nonroot:nonroot /bos-veri /veri
WORKDIR /veri
ENTRYPOINT ["/usr/local/bin/sahaoku"]
CMD ["--help"]
