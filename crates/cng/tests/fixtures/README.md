# Synthetic RSA PFX test archives

These two archives contain only the original, public, test-only server RSA
certificate and key from `fixtures/pki`. Neither key nor password is secret.
Both PFX archives use password `xenora`; do not trust or reuse the keys.

Generated with native arm64 OpenSSL 3.5.9 from the repository root:

```sh
openssl x509 -inform DER -in fixtures/pki/server-rsa.der -out /tmp/xenora-rsa-cert.pem
openssl pkey -inform DER -in fixtures/pki/server-rsa.key -out /tmp/xenora-rsa-key.pem
openssl pkcs12 -export -in /tmp/xenora-rsa-cert.pem -inkey /tmp/xenora-rsa-key.pem \
  -name 'Xenora RSA fixture' -passout pass:xenora -out crates/cng/tests/fixtures/pfx-modern.p12
openssl pkcs12 -export -in /tmp/xenora-rsa-cert.pem -inkey /tmp/xenora-rsa-key.pem \
  -name 'Xenora RSA fixture' -passout pass:xenora -certpbe PBE-SHA1-3DES \
  -keypbe PBE-SHA1-3DES -macalg sha1 -out crates/cng/tests/fixtures/pfx-legacy.p12
```

The modern archive has HMAC-SHA256 MAC and PBES2/PBKDF2-HMAC-SHA256/
AES-256-CBC encrypted certificate and private-key bags. The legacy archive has
HMAC-SHA1 MAC and RFC 7292 SHA1/3DES PBE for both bags. OpenSSL generates
fresh salts and IVs, so regeneration yields different bytes.

The CMS `enveloped.der` witness was produced from the same original server
certificate and `fixtures/pki/message.bin` by:

```sh
openssl cms -encrypt -binary -aes256 -in fixtures/pki/message.bin \
  -outform DER -out crates/cng/tests/fixtures/enveloped.der /tmp/xenora-rsa-cert.pem
```

It contains one RSA PKCS#1 v1.5 recipient and AES-256-CBC content.
