// SPDX-License-Identifier: GPL-3.0-or-later
//! Public RFC 6979 vectors and independent RSA fixture checks.
use xenora_tls::{
    der,
    pk::{self, HashAlgorithm, PublicKey, SignatureAlgorithm, SigningKey},
};

fn hex(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn rfc6979_p256_sha256_sample() {
    // RFC 6979 Appendix A.2.5 (message "sample", SHA-256).
    let secret = hex("C9AFA9D845BA75166B5C215767B1D6934E50C3DB36E89B127B8A622B120F6721")
        .try_into()
        .unwrap();
    let public = hex(concat!(
        "04",
        "60FED4BA255A9D31C961EB74C6356D68C049B8923B61FA6CE669622E60F29FB6",
        "7903FE1008B8BC99A41AE9E95628BC64F2F1B20C2D7E9F5177A3C294D4462299"
    ))
    .try_into()
    .unwrap();
    let signature = hex(concat!(
        "3046022100",
        "EFD48B2AACB6A8FD1140DD9CD45E81D69D2C877B56AAF991C34D0EA84EAF3716",
        "022100",
        "F7CB1C942D657C41D436C7A1B6E29F65F3E900DBB9AFF4064DC4AB2F843ACDA8"
    ));
    let algorithm = SignatureAlgorithm::EcdsaP256(HashAlgorithm::Sha256);
    assert_eq!(pk::p256_public(&secret).unwrap(), public);
    assert_eq!(
        pk::sign(&SigningKey::P256(secret), algorithm, b"sample").unwrap(),
        signature
    );
    pk::verify(&PublicKey::P256(public), algorithm, b"sample", &signature).unwrap();
    assert!(pk::verify(&PublicKey::P256(public), algorithm, b"tampered", &signature).is_err());
}

#[test]
fn p256_shared_generator() {
    let mut a = [0; 32];
    a[31] = 1;
    let mut b = [0; 32];
    b[31] = 2;
    // SEC 2 generator (d=1); ECDHE with d=1 returns peer x.
    let generator = hex(concat!(
        "04",
        "6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296",
        "4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5"
    ));
    assert_eq!(pk::p256_public(&a).unwrap().as_slice(), generator);
    let b_public = pk::p256_public(&b).unwrap();
    assert_eq!(
        &b_public[1..33],
        hex("7CF27B188D034F7E8A52380304B51AC3C08969E277F21B35A60B48FC47669978")
    );
    assert_eq!(
        pk::p256_shared(&a, &b_public).unwrap(),
        pk::p256_shared(&b, &generator).unwrap()
    );
    assert!(pk::p256_shared(&[0; 32], &generator).is_err());
    let mut invalid = generator;
    invalid[64] ^= 1;
    assert!(pk::p256_shared(&a, &invalid).is_err());
}

#[test]
fn der_rejects_noncanonical_and_truncated() {
    for input in [
        &[][..],
        &[0x30, 0x80, 0, 0],
        &[0x30, 0x81, 0],
        &[0x30, 0x82, 0, 128],
        &[0x1f, 1, 0],
        &[2, 2, 0, 1],
        &[2, 2, 255, 128],
        &[1, 1, 1],
        &[3, 2, 1, 1],
        &[5, 1, 0],
        &[6, 2, 128, 0],
        &[0x30, 3, 2, 2, 0],
        &[0x31, 6, 2, 1, 2, 2, 1, 1],
        &[2, 1, 0, 0],
    ] {
        assert!(der::validate(input).is_err(), "accepted {input:?}");
    }
    assert!(der::validate(&[0x30, 3, 2, 1, 0]).is_ok());
    let mut nested = vec![5, 0];
    for _ in 0..=der::MAX_DEPTH {
        let mut parent = vec![0x30, nested.len() as u8];
        parent.extend(nested);
        nested = parent;
    }
    assert!(der::validate(&nested).is_err());
}

#[test]
fn rsa_vectors_generated_with_libressl() {
    // Synthetic 2048-bit RSA key generated independently with LibreSSL 3.3.6.
    // The signatures use openssl dgst -sha{256,384,512} -sign.
    // PSS additionally uses -sigopt rsa_padding_mode:pss -sigopt rsa_pss_saltlen:-1.
    let modulus = hex(concat!(
        "ed7c989de9aea92975bf86b49a06f1db8c86960e3b77788e74bba37e4e87d9a5",
        "3776ed8af5b906beb5b62013f54587e9d80b34a705b37a98766de4d6f9953bc3",
        "29cd00ae4a96f513f0a85762f2474dddc8073da2c5bbea030e794a09fd3c91ca",
        "f53ac38fbc7336749491c8b5325a7a388daec84904fe03f91d43135880bdb9c7",
        "0b9773fbd999d19998b6a5ee8f1fc1fae33fd7ac0818ee617744b37754be4b5e",
        "9100b52d057b8619a0c197dcd8c7f7c559e459ecdfd6050b0447cd96a7e00425",
        "8f7d61f1b41b3a74ba71f69fb4c79290cdbd2cb695d4f44e7c524305598f9fe9",
        "6d5d37e57f43c7fb8acd0a211f9381a6b1c22a7b341e8db6c8b21cbb4a74830d",
    ));
    let private_exponent = hex(concat!(
        "1a1292c2cb73f4786bc7f22703bdfd71881502865f7af74e547c812f8db99668",
        "70156b70d51752293fd3d5e3bb0abe282b22d7cdfa6f40e75a21287d7d7b27cb",
        "7e5c5655cc34948572e75868b186a882cfc213bf3a0c2e5dd589f559f16663ef",
        "2f4b1b4b3d7a3ca141ea5b69a13493b47fc18f958ca9c28fe7e9844734232031",
        "06edd6f14e2920fe9c2b44dd55cbe22b201e2c9b6e22f4d469b4aa1e2b1fe3e9",
        "00628dcf8f645c2162b9732180239542750eb220a3ee2039ef9e1ee5afeb8943",
        "bbf24287532dc82021c25af9936e40912a7a5daa4729e642aeb70c32364e09cf",
        "a38d2a842023dce706cf0add42d7e1f21aadbc7eb1976589040585b1e76ffc01",
    ));
    let public = PublicKey::Rsa {
        modulus: modulus.clone(),
        exponent: vec![1, 0, 1],
    };
    let private = SigningKey::Rsa {
        modulus,
        private_exponent,
    };
    let message = b"Xenora RSA test fixture";
    let fixtures = [
        (
            SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha256),
            hex(concat!(
                "92b2345282100d481a9fdccbea3f2c53e69799da06e2d6fef120d5296cb03b1b",
                "71f2d7d45110497559540b4a5b3f07b538f1341fa70d44c10391d3333f0f3567",
                "8e407d8832434e7ab08174f20ef259b7314b2508fb637e244129d075581e372e",
                "cfd3fbe034ae04bcc2693f155a3c0bd40fb5010f71a1ad852b9b12446721cad1",
                "d16faa0cb3e43ab36bf46d04392e286fc13145e79828174899309efadeb3d1ae",
                "675a44e3ef70c95de0346609cf6c21361a1410eba6533bf060bd81536d4a216f",
                "71ccaec40eb5df94da58511cf97709ad1d32d7000ecf63520ff1e2762a007c9d",
                "b2f8af8c8ae07138f34a71dc68a1d543c6bfdec8367ca429b0281190bebc2a23",
            )),
        ),
        (
            SignatureAlgorithm::RsaPss(HashAlgorithm::Sha256),
            hex(concat!(
                "4274567acc07cb7ef70b0f36b4ba3fe7588524d55aea8560b27269371dfde59e",
                "e43348fd81ea4ec26794fb188007398d7d0e2f75e914c0e6cba65de41f05f73e",
                "e09a8b16845b1a61e3e5ba33c71888a749678765f72251f673b8f298e88ba0eb",
                "b1d9789bca2c2a95918a5cd0fdbdeb74ab79f3599a3d6423c911c16ee52d4366",
                "402f953902382c7a5ceceda96f9fc1fe7789642f3dd77a52ccdc0d2005381b7b",
                "6cf064732d8df066005b52f9d964ad018395a16a853508918d6e3cf82a830f38",
                "19b966781396c005768401d67386dba0257504dad857de9733a123b8cacebfc4",
                "67061103a06e08154c669a2500288cd8f7969b2788ef52fc8ab1959b30d650bc",
            )),
        ),
        (
            SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha384),
            hex(concat!(
                "d3b24202fa504872d26ce3d8a6d2aa3f75a1c095ca8e8d3823505f8edc495bba",
                "108c3d5bf79bada4cddbd51cd598c8565d93d318075e55d433a8e42f526c3d03",
                "af72e605bdeaa7f34ec5057d55e673d50f0bdd876b90d52027a8d5b0ca11fe95",
                "1df1a375c750985d66bea9acf8b00c856d1eb38a4adf281b241d947bec31d4d2",
                "00f1db4ff647b133b1c8a2ba42ffa2404a2f5ccee920efb4b078939510654925",
                "daa7f40887396003e77a3f7cbdca52d4648454f95b215a90a1a04b0f3fe307c3",
                "49d379e4015bc302e25a7954128457a8246ef453eb069de5da65fe1159eb04eb",
                "c8ab110a9a70d1784f5e3ec691ec4d1d1e87d50c3bfa0224377b6d60d0d6ec62",
            )),
        ),
        (
            SignatureAlgorithm::RsaPss(HashAlgorithm::Sha384),
            hex(concat!(
                "3bfbcf7198b46b9c2d59797b636fb3459fb9e50473318852a07eadb28da210e1",
                "08b920ab477332b91e6e6ecfbef1f18c9dc902d79e9cfb291037e1bdfc69d8d1",
                "c2b544730d1a0f2bea38c764bb671ad1d7bd517999311c395c6260a0ed1da2f8",
                "8563bc3ab5abde8c0231ef98f181fc54506000c3df653ef44c5e4ddfcf538b13",
                "c29099a2d65bc5f047fb3aa61d5a687bbfc2a418423cf1f104853416a59aeef7",
                "dc4e3dc650913fccc274ab1c508efdc8d60a1f1be8926cbca5175631473701a1",
                "b7a67b2d70c9616c78e258e1434fae58c8bbe1fa96c610a902fb0e93d690f9a4",
                "83c8849e38aaebc8c032c249a8da0395d131571724c672134e38a91dff91c448",
            )),
        ),
        (
            SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha512),
            hex(concat!(
                "5e49ad2296cf5a5b5f18e3b062e98693958c3e8ae5b27ebbc5dfe80abe9f5c33",
                "583ce658930836a90c28499c5b54058afb8787de96e940c660a515f12e9759ab",
                "903bcb74edd967b0b85dc88d84dc2910450df4adc44b07eb2499c8a7e4509e7a",
                "b1247a2aff1f712479632bcb2467718ab22121e4b2ea589c04f44d43af73a9aa",
                "66546305e1e30963cd50e57b0f22e2574b9c85ab6b071d65fa435ff3f868ee6c",
                "62c46990510cc8642def0c1da0a637c24bffb1a6d780935da422c4f279f2d701",
                "0dc4bb421149e8f657c679acce63b507279f0bf4287595379b49751ff60b3544",
                "7e96c4889f260de347574041321326ed765b43b00ff06463fc11114a18780a46",
            )),
        ),
        (
            SignatureAlgorithm::RsaPss(HashAlgorithm::Sha512),
            hex(concat!(
                "8d6899dea0c326c3cc826fb401be29ed2da2aad9411edb7d967223a233550200",
                "bac0b5ea5109923cc4ce83a0fd607c859b0b04b14671cfd67ab1fd952b249200",
                "032a29a1fefb862f95be131c681ab45ff46fbde3882e2aeb49e93bf2535cc9f8",
                "c902cc7403389f8a5792fe6c6afcd3decd191657af501e8963e530105b1c8474",
                "03da5672be9e9374c51ebcb85b2fee82ea8ce9315a3188f5bef8cb21e709eef6",
                "40e98eeab5f30ae0f9d3d43ed9172e2d326a9e681d46de88d73825b63ecf2519",
                "082146688b27dc1a50073829c69f2467630bbcca2baa103cb6d59a76035684a4",
                "99e77499a66164bd3b5f42dd4501d55b6cba4c5ee0fbf0427fadc82e5cce845e",
            )),
        ),
    ];
    for (algorithm, signature) in fixtures {
        pk::verify(&public, algorithm, message, &signature).unwrap();
        assert!(pk::verify(&public, algorithm, b"altered", &signature).is_err());
        let mut tampered = signature.clone();
        tampered[10] ^= 1;
        assert!(pk::verify(&public, algorithm, message, &tampered).is_err());
        if algorithm == SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha256) {
            assert_eq!(pk::sign(&private, algorithm, message).unwrap(), signature);
        }
    }
}
