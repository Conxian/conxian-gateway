# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0](https://github.com/Conxian/conxian-gateway/compare/v0.1.5...v0.2.0) (2026-12-17)


### Features

* **adapters:** cryptographic 2/3 quorum for Babylon finality and Fedimint guardians ([#961](https://github.com/Conxian/conxian-gateway/issues/961), [#963](https://github.com/Conxian/conxian-gateway/issues/963)) ([3533e44](https://github.com/Conxian/conxian-gateway/commit/3533e44c34d70fa76eb923228ed81ddcdfa0cbba))
* **adapters:** cryptographic 2/3 quorum for Babylon finality and Fedimint guardians ([#961](https://github.com/Conxian/conxian-gateway/issues/961), [#963](https://github.com/Conxian/conxian-gateway/issues/963)) ([1f0a8bf](https://github.com/Conxian/conxian-gateway/commit/1f0a8bf9a6f410476bb8cfba47a80ab6658e3368))
* **audit,l402:** record managed denials to the audit sink; lock L402 wire header ([f674081](https://github.com/Conxian/conxian-gateway/commit/f674081a9d0fe0362000c596406a4afacbc5e7a2))
* **audit:** bounded rotating durable file sink ([#1396](https://github.com/Conxian/conxian-gateway/issues/1396)) ([3997ac3](https://github.com/Conxian/conxian-gateway/commit/3997ac352d8f74a5fd8e9c3c92b1206ba58a42ff))
* **audit:** bounded rotating durable file sink ([#1396](https://github.com/Conxian/conxian-gateway/issues/1396)) ([b70c880](https://github.com/Conxian/conxian-gateway/commit/b70c88051cdbaee72bee64d334da31337d5449c6))
* **audit:** shared Postgres audit sink with retention ([#1396](https://github.com/Conxian/conxian-gateway/issues/1396)) ([fc012a3](https://github.com/Conxian/conxian-gateway/commit/fc012a36ded6ac020371aa26cfe9dc13023ae3a7))
* **audit:** shared Postgres audit sink with retention ([#1396](https://github.com/Conxian/conxian-gateway/issues/1396)) ([dea2aca](https://github.com/Conxian/conxian-gateway/commit/dea2acad160740f50e5a62a8090c593ede6c820b))
* **billing:** durable Postgres rate-lock + verify idempotency store ([1b991b3](https://github.com/Conxian/conxian-gateway/commit/1b991b30bda82e0582555f7c3a59b3e66a2cfac1))
* **billing:** durable Postgres rate-lock + verify idempotency store (multi-replica) ([73fa728](https://github.com/Conxian/conxian-gateway/commit/73fa728bb95af4f947566032d59b36dcd1b233d1))
* **billing:** USD-target quote with rate lock ([#1242](https://github.com/Conxian/conxian-gateway/issues/1242)) ([4d9c7aa](https://github.com/Conxian/conxian-gateway/commit/4d9c7aaf1e9fef6c96bd579a6b92e9dd872b79e6))
* **billing:** USD-target quote with rate lock ([#1242](https://github.com/Conxian/conxian-gateway/issues/1242)) ([44c9fdc](https://github.com/Conxian/conxian-gateway/commit/44c9fdc30473a1b1e71210f3a7c9a3790d093da3))
* **dlc:** feature-gated Stage 1 conformance path ([#729](https://github.com/Conxian/conxian-gateway/issues/729)) ([7d877c3](https://github.com/Conxian/conxian-gateway/commit/7d877c370379bc1ebe884c4a50551abe7e82c779))
* **dlc:** feature-gated Stage 1 conformance path ([#729](https://github.com/Conxian/conxian-gateway/issues/729)) ([62c96f4](https://github.com/Conxian/conxian-gateway/commit/62c96f4a5ec080ae90313c0d0a0bf56ee8366a05))
* **dlc:** feature-gated Stage 1 conformance path ([#729](https://github.com/Conxian/conxian-gateway/issues/729)) ([#1462](https://github.com/Conxian/conxian-gateway/issues/1462)) ([7d877c3](https://github.com/Conxian/conxian-gateway/commit/7d877c370379bc1ebe884c4a50551abe7e82c779))
* **health:** separate liveness from readiness, and report build identity ([6d815bd](https://github.com/Conxian/conxian-gateway/commit/6d815bdba13179b73437ab8e68c3990c837228c9))
* **health:** separate liveness from readiness, and report build identity ([15b8664](https://github.com/Conxian/conxian-gateway/commit/15b86646169d0ad71f9762dd65955ab3bb1d7788))
* hosted card claim and no-op webhook mints ([5a9e988](https://github.com/Conxian/conxian-gateway/commit/5a9e988da5067664867c7f92e4209429a240ce24))
* hosted card claim endpoint and race-safe webhook mints ([8d76bba](https://github.com/Conxian/conxian-gateway/commit/8d76bba871fb8dcd859c998eb7fbc1fdc6a78873))
* installable Trad module and live blockchain rail health ([5246856](https://github.com/Conxian/conxian-gateway/commit/524685667e4f851fca58ee05a6f08ca540816f2f))
* installable Trad module and live blockchain rail health ([e7b33a4](https://github.com/Conxian/conxian-gateway/commit/e7b33a4471bd875108f4a15792046248926b4ca1))
* **l402:** add /.well-known/l402 discovery document ([#976](https://github.com/Conxian/conxian-gateway/issues/976)) ([295ed6d](https://github.com/Conxian/conxian-gateway/commit/295ed6d94dc2355cc453e402937f98428f98af68))
* **l402:** conform Lightning-402 path to L402 with a real macaroon ([#976](https://github.com/Conxian/conxian-gateway/issues/976)) ([fb05e79](https://github.com/Conxian/conxian-gateway/commit/fb05e7964717f69759b2e1d2827eb9ebbd94dad2))
* **l402:** make L402 canonical and deprecate the x402 discovery alias ([#976](https://github.com/Conxian/conxian-gateway/issues/976)) ([0d4156b](https://github.com/Conxian/conxian-gateway/commit/0d4156b725bfc911bc217cfd70791dcc4c450741))
* **l402:** make L402 canonical, deprecate the x402 discovery alias ([#976](https://github.com/Conxian/conxian-gateway/issues/976)) ([e55f4db](https://github.com/Conxian/conxian-gateway/commit/e55f4dbf05f479b9e260f7cad9a5f15416ce84c1))
* **liquidity:** add lease demand sizing and launch checklist ([9718a28](https://github.com/Conxian/conxian-gateway/commit/9718a28137c12c587babdfe870e2c2185d4f4c08))
* **liquidity:** add quote-only Pool/Magma market adapter ([a239b3a](https://github.com/Conxian/conxian-gateway/commit/a239b3a8923a7b31926a7531bad5c12ec342216a))
* **liquidity:** non-custodial lease quote/policy surface ([6b9e223](https://github.com/Conxian/conxian-gateway/commit/6b9e22308c3694cd92e7e590050c7d433cec44aa))
* **liquidity:** non-custodial lease quote/policy surface ([9838b29](https://github.com/Conxian/conxian-gateway/commit/9838b29589358cac703f5598d924eae5d25c4d01))
* **liquidity:** quote-only Pool/Magma market adapter ([ae42872](https://github.com/Conxian/conxian-gateway/commit/ae42872feaba83687c048975db150232ef4701d3))
* **liquidity:** read-only multi-asset snapshot and rebalance planner ([7ce5e96](https://github.com/Conxian/conxian-gateway/commit/7ce5e966e6c873781871f52522110130d16c2e79))
* **liquidity:** read-only multi-asset snapshot and rebalance planner ([14a82d3](https://github.com/Conxian/conxian-gateway/commit/14a82d3b5831ebe7fbc0619db0a9cf9064849a1b))
* managed-key account and rotation endpoints ([13ba11c](https://github.com/Conxian/conxian-gateway/commit/13ba11ce998947b12b0870d37050bfe0799581e8))
* **openapi:** add shared route registry for the agent surface ([2740b50](https://github.com/Conxian/conxian-gateway/commit/2740b50a5593199a81e4c598a3495b3ae459eb75))
* **openapi:** add shared route registry for the agent surface ([0421f19](https://github.com/Conxian/conxian-gateway/commit/0421f19a788cdc2dbffe79e4dd857d7929834265))
* **openapi:** publish live public routes and declare card routes ([902f003](https://github.com/Conxian/conxian-gateway/commit/902f00312954ec4e6427a7fb3e8240cf64f0ce0a))
* **openapi:** publish live public routes and declare card routes ([88531f5](https://github.com/Conxian/conxian-gateway/commit/88531f56d333cfd9f295ade4f09d77ced3867b68))
* **openapi:** publish metered managed operations from the registry ([b25e6de](https://github.com/Conxian/conxian-gateway/commit/b25e6debea698a14f8970f4d3f6d8acabe31fc8e))
* **openapi:** publish metered managed operations from the registry ([3406c8a](https://github.com/Conxian/conxian-gateway/commit/3406c8a16b5294a7dd6fae3f1d32ba10db44a7ba))
* **payments:** add Payfast sandbox checkout and ITN ([13a072d](https://github.com/Conxian/conxian-gateway/commit/13a072d4d5df9e9c14c2dc04f01d309f9d8ecd4b))
* **payments:** add Payfast sandbox checkout and ITN ([a8d1b53](https://github.com/Conxian/conxian-gateway/commit/a8d1b53ea544316e848d0cd480718698b8969e2b))
* **paystack:** recover a card key from the receipt email and reference ([336f9b7](https://github.com/Conxian/conxian-gateway/commit/336f9b78576e737fdfb85321255fb63f83285ace))
* **paystack:** recover a card key from the receipt reference and email ([6a0d2ca](https://github.com/Conxian/conxian-gateway/commit/6a0d2ca9d05ae871a5d368660548034b95d19a9e))
* **rate-limit:** atomic Redis/KeyDB shared backend ([#1396](https://github.com/Conxian/conxian-gateway/issues/1396)) ([dbe4643](https://github.com/Conxian/conxian-gateway/commit/dbe4643b401eaf1702ae41dff40ade3c07e09028))
* **rate-limit:** atomic Redis/KeyDB shared backend ([#1396](https://github.com/Conxian/conxian-gateway/issues/1396)) ([bca1b6c](https://github.com/Conxian/conxian-gateway/commit/bca1b6c8ffc54b5a67ece2cccd3369447d06f17c))
* **ratelimit:** pluggable backend with fail-closed shared mode + audit sink ([#1396](https://github.com/Conxian/conxian-gateway/issues/1396)) ([abd6de3](https://github.com/Conxian/conxian-gateway/commit/abd6de3f76c9f0eaec2de9c98bddba67694425d3))
* **release:** adopt the shared release standard ([23a024a](https://github.com/Conxian/conxian-gateway/commit/23a024a3e48d70d48c311c0cf1699107afac7d86))
* **release:** adopt the shared release standard ([2d33a30](https://github.com/Conxian/conxian-gateway/commit/2d33a303f7221787ccb4a3ccc1deeea02c34c6aa))
* **residue-scan:** block a private key shaped like hex from reaching a promotion ([5c3055a](https://github.com/Conxian/conxian-gateway/commit/5c3055a5404f3faf0cde393dad6580e55d5de825))
* **rgb:** issuer-scoped schema allowlist in the RGB issuer policy ([#964](https://github.com/Conxian/conxian-gateway/issues/964)) ([efebae9](https://github.com/Conxian/conxian-gateway/commit/efebae9e467add15cf166548cadcec4c54306265))
* **rgb:** issuer-scoped schema allowlist in the RGB issuer policy ([#964](https://github.com/Conxian/conxian-gateway/issues/964)) ([0ac7381](https://github.com/Conxian/conxian-gateway/commit/0ac7381711eae48ee4128aedf8349c851fcd4fc2))
* **rpc:** Core-aligned verified RPC catalog and public directory ([edc204e](https://github.com/Conxian/conxian-gateway/commit/edc204ee27f125730b1e3d1e07b51086688054f4))
* **rpc:** Core-aligned verified RPC catalog and public directory ([437f0bd](https://github.com/Conxian/conxian-gateway/commit/437f0bd16828d4b3c554c9d0d9ae3667eaa80289))
* **rpc:** observe-only EVM and Solana adapters ([a91c45c](https://github.com/Conxian/conxian-gateway/commit/a91c45c476361a43cf49ad85775e6ac7682ffbdf))
* **signing:** offer BIP-327 MuSig2 signature aggregation ([332034f](https://github.com/Conxian/conxian-gateway/commit/332034f3d56e9b6777aded8de94ef481b689413f))
* **treasury:** evaluate rail inputs and fail closed on stale/missing ([#531](https://github.com/Conxian/conxian-gateway/issues/531)) ([b841384](https://github.com/Conxian/conxian-gateway/commit/b84138456c3bf97da52f7d5520bdf646ccb3add5))
* **treasury:** HTTP measured-input feed + roadmap update ([#531](https://github.com/Conxian/conxian-gateway/issues/531)) ([0ba44ea](https://github.com/Conxian/conxian-gateway/commit/0ba44ea0fc8d4f4dc1c4096f5316c943a1dd2bd8))
* **treasury:** HTTP measured-input feed + roadmap update ([#531](https://github.com/Conxian/conxian-gateway/issues/531)) ([734f93c](https://github.com/Conxian/conxian-gateway/commit/734f93c48ccf079f45337fb75f6b284d7adf23ef))
* **treasury:** versioned measured fee/congestion input bindings ([#531](https://github.com/Conxian/conxian-gateway/issues/531)) ([3af4a1b](https://github.com/Conxian/conxian-gateway/commit/3af4a1b50a984251acb083819a5c9d1a382476e7))
* **treasury:** versioned measured fee/congestion input bindings ([#531](https://github.com/Conxian/conxian-gateway/issues/531)) ([34f1f9e](https://github.com/Conxian/conxian-gateway/commit/34f1f9e7e3ec826d61c1fea785a768399551aa5b))
* **treasury:** wire measured load oracle into the dynamic fee calculation ([#531](https://github.com/Conxian/conxian-gateway/issues/531)) ([31a459c](https://github.com/Conxian/conxian-gateway/commit/31a459c4b0aa7ae1624060c0d4b30f23dcbdde82))
* **treasury:** wire measured load oracle into the dynamic fee calculation ([#531](https://github.com/Conxian/conxian-gateway/issues/531)) ([c1b2b82](https://github.com/Conxian/conxian-gateway/commit/c1b2b82ff2a74603c3b9d96c6002156a0f46149d))


### Bug Fixes

* **acceptance:** stop logging key material and weak-hashing the API key ([b1311a0](https://github.com/Conxian/conxian-gateway/commit/b1311a093b226e9f3f8ae255b92e02c14aa8fa8b))
* **acceptance:** stop logging key material and weak-hashing the API key (CodeQL high x2) ([d6b46a7](https://github.com/Conxian/conxian-gateway/commit/d6b46a7d95a7113f6594d5353939bf00517b7203))
* **adapters:** remove simulated transaction preparation ([df9f28a](https://github.com/Conxian/conxian-gateway/commit/df9f28a3114d5208174f8d90b979423084cc6812))
* **adapters:** remove simulated transaction preparation ([2102c93](https://github.com/Conxian/conxian-gateway/commit/2102c9335acd581a6ecf5e855416e3fad4d56e44))
* **api:** classify every mounted route; publish nothing new ([bd5a4c3](https://github.com/Conxian/conxian-gateway/commit/bd5a4c35ce41273ee850e51552f50820f9e706c7))
* **api:** classify every mounted route; publish nothing new ([e64fbdd](https://github.com/Conxian/conxian-gateway/commit/e64fbdd0fd8b981e544a2d6e3d0758952cb49eb4))
* **auth:** scope the remaining private billing and module routes ([25db349](https://github.com/Conxian/conxian-gateway/commit/25db349bea09f2f93f680dbee9ab15c74fc75f10))
* **auth:** scope the remaining private billing and module routes ([6dd23f9](https://github.com/Conxian/conxian-gateway/commit/6dd23f9dc88a7912ae921a9c36a10dc86edce5e3))
* **billing:** close card checkout until settlement is qualified ([1f08eb9](https://github.com/Conxian/conxian-gateway/commit/1f08eb9383b1164e7ddce333af5f40c25d1c7213))
* **billing:** close card checkout until settlement is qualified ([1cfe62d](https://github.com/Conxian/conxian-gateway/commit/1cfe62df4bdbc3642f73fdee2b0b908acda09f6c)), refs [#1329](https://github.com/Conxian/conxian-gateway/issues/1329)
* **billing:** discount the marginal messages, not the whole bill ([ca76530](https://github.com/Conxian/conxian-gateway/commit/ca765303eece15b2b64c469e5cb1e5a844cd58c3))
* **billing:** enforce rate-lock TTL and make verify idempotent per invoice ([c783ec1](https://github.com/Conxian/conxian-gateway/commit/c783ec1a429632f5b7989cecbe4e93bd44dcbbe2))
* **billing:** enforce rate-lock TTL and make verify idempotent per invoice ([9ff0358](https://github.com/Conxian/conxian-gateway/commit/9ff035804979efd0909c057dd0d687a3eaccbf4a))
* **billing:** enforce the CPA three-year credit floor ([#1300](https://github.com/Conxian/conxian-gateway/issues/1300)) ([52613f8](https://github.com/Conxian/conxian-gateway/commit/52613f8c00c79e15783f07e3bf87a42381ca4179))
* **billing:** reject an invoice with no payment request or zero amount ([#407](https://github.com/Conxian/conxian-gateway/issues/407)) ([7fdb473](https://github.com/Conxian/conxian-gateway/commit/7fdb4737b415b8d11fbae54c334574de1244311b))
* **billing:** reject an invoice with no payment request or zero amount ([#407](https://github.com/Conxian/conxian-gateway/issues/407)) ([27d7019](https://github.com/Conxian/conxian-gateway/commit/27d7019240ae2a3e08afedb0227e5de9ecf69251))
* **billing:** send an explicit User-Agent to Paystack ([b700184](https://github.com/Conxian/conxian-gateway/commit/b7001840b32a689d1da31736d29b02631e7e69c9))
* **billing:** send an explicit User-Agent to Paystack ([5e3b2ee](https://github.com/Conxian/conxian-gateway/commit/5e3b2ee914a6f823f88f2e4c38cdddea9fdc84b6))
* **ci:** accept the release-please version-bump PR route into main ([3fafdc9](https://github.com/Conxian/conxian-gateway/commit/3fafdc9844a280a926d4e477a0785a3d4b69629d))
* **ci:** accept the release-please version-bump PR route into main ([aea1ee8](https://github.com/Conxian/conxian-gateway/commit/aea1ee8ec08bd9ae657f637cf76fa0d1ae3173f0))
* **ci:** exclude vendored snapshots from the residue scan ([f9b4731](https://github.com/Conxian/conxian-gateway/commit/f9b4731b1439e722fe5147139ea08fbeeae5593c))
* **ci:** exclude vendored snapshots from the residue scan ([#1465](https://github.com/Conxian/conxian-gateway/issues/1465)) ([f9b4731](https://github.com/Conxian/conxian-gateway/commit/f9b4731b1439e722fe5147139ea08fbeeae5593c))
* **ci:** exclude vendored third-party snapshots from the residue scan ([cb006bd](https://github.com/Conxian/conxian-gateway/commit/cb006bdfd65962d7efd534d28bde18bb18dc0297))
* **ci:** gate the Payfast env step on a repository variable ([90bbc4d](https://github.com/Conxian/conxian-gateway/commit/90bbc4da7b4dcead74357cdbd1086d0e7c190408))
* **ci:** gate the Payfast env step on a repository variable ([2466245](https://github.com/Conxian/conxian-gateway/commit/24662450ec9ad0a6e6cfafd15cb277b51209e822))
* **ci:** keep the residue-scan comment free of the todo macro ([d006bfd](https://github.com/Conxian/conxian-gateway/commit/d006bfd1fbadb977195d931ad94c71e32fcb5b68))
* **ci:** keep the residue-scan comment free of the todo macro ([ac794a2](https://github.com/Conxian/conxian-gateway/commit/ac794a2e3016c3d15c3dc70b05cf05aa515c73ae))
* **ci:** keep the residue-scan comment free of the todo macro ([#1466](https://github.com/Conxian/conxian-gateway/issues/1466)) ([d006bfd](https://github.com/Conxian/conxian-gateway/commit/d006bfd1fbadb977195d931ad94c71e32fcb5b68))
* **ci:** release env lock before await in managed_denials test ([63b4fdd](https://github.com/Conxian/conxian-gateway/commit/63b4fdd85a6092f847dfeb2f81ab1c81ce6162d5))
* CPA credit floor, fiat tenant boundary, and Lightning billing ([#1300](https://github.com/Conxian/conxian-gateway/issues/1300) [#1222](https://github.com/Conxian/conxian-gateway/issues/1222) [#507](https://github.com/Conxian/conxian-gateway/issues/507)) ([4ba024e](https://github.com/Conxian/conxian-gateway/commit/4ba024e2bade3a694027c4963f01a178ecce660b))
* **deploy:** accept dirty=false in build identity assert ([3188719](https://github.com/Conxian/conxian-gateway/commit/31887197d34506b280ff85ce45b3fb202af906fc))
* **deploy:** accept dirty=false in build identity assert ([0271c8f](https://github.com/Conxian/conxian-gateway/commit/0271c8f15c0ceb985a56be26ebd8219ee04abae6))
* **deploy:** stamp and assert gateway build identity ([462a7e7](https://github.com/Conxian/conxian-gateway/commit/462a7e76f22712621bd783c0b6f632fb7855079a))
* **deploy:** stamp gateway build identity and assert it ([#1255](https://github.com/Conxian/conxian-gateway/issues/1255)) ([2481053](https://github.com/Conxian/conxian-gateway/commit/2481053f26b0ca4c257331db6c6a43be80cdab01))
* **deps:** bump minimatch 11.x to 11.0.13 (CVE-2026-141514) ([24f050b](https://github.com/Conxian/conxian-gateway/commit/24f050bdc800cfb1090ce339a7796611ff644e65))
* **deps:** bump minimatch 11.x to 11.0.13 (CVE-2026-141514) ([7ce0b07](https://github.com/Conxian/conxian-gateway/commit/7ce0b07636a474ceb0164862b3fb380bd52809d0))
* **deps:** raise the vite resolution to the patched 8.3.7 line ([50801da](https://github.com/Conxian/conxian-gateway/commit/50801da636005268acde9e28c093347245689b62))
* **deps:** raise the vite resolution to the patched line ([e9a35ce](https://github.com/Conxian/conxian-gateway/commit/e9a35ce4cf085b100605767107f121d3aa5137d5))
* **deps:** serde_json -&gt; 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650) ([bb2d297](https://github.com/Conxian/conxian-gateway/commit/bb2d297ddc8746814151f54e1ed89d7d75f8e0ca))
* **discovery:** stop publishing operations this deployment does not serve ([6e7bfa9](https://github.com/Conxian/conxian-gateway/commit/6e7bfa96e218f273a65ad68244b351c1834e12e8))
* **discovery:** stop publishing operations this deployment does not serve ([336d4f1](https://github.com/Conxian/conxian-gateway/commit/336d4f1eeea9ae015542661a563ca08c945178ee))
* **fedimint:** fail closed without a discovered federation ([1947de2](https://github.com/Conxian/conxian-gateway/commit/1947de270911bb3a77c5a329b0a4a6578da49421))
* **fedimint:** fail closed without a discovered federation ([#1056](https://github.com/Conxian/conxian-gateway/issues/1056)) ([2a510eb](https://github.com/Conxian/conxian-gateway/commit/2a510ebd923bfe368372596ed1b390b462fd341a))
* **fiat:** restrict the shared on-ramp to allowlisted tenants ([#1222](https://github.com/Conxian/conxian-gateway/issues/1222)) ([1f8cfa4](https://github.com/Conxian/conxian-gateway/commit/1f8cfa4e3d3ee686e4e97bd1f5168b9a3aa0c44d))
* **m2m:** map and assert bitflow + liquidity bearer scopes ([#1395](https://github.com/Conxian/conxian-gateway/issues/1395)) ([c6d51ce](https://github.com/Conxian/conxian-gateway/commit/c6d51ce12e77a43e7d783f42e90d88447e435a40))
* **onboarding:** validate the key body first, and say that rotation revokes ([4ae7eb8](https://github.com/Conxian/conxian-gateway/commit/4ae7eb89df00e43b91e6f140b5558104bdcdb9ec))
* **onboarding:** validate the key body first, and say that rotation revokes ([2d0ca42](https://github.com/Conxian/conxian-gateway/commit/2d0ca42ed7d8ae1ce23ae86091b89464fb6ade07))
* **payfast:** match PHP urlencode for tilde in signatures ([d364663](https://github.com/Conxian/conxian-gateway/commit/d364663418964b1c0ce3633f68bc6725f16688d2))
* **promotion:** enable auto-merge instead of an admin merge ([73d57a3](https://github.com/Conxian/conxian-gateway/commit/73d57a3a54ca00c34e5a7846f6bc0e8998849614))
* **promotion:** enable auto-merge instead of an admin merge ([b41ddc8](https://github.com/Conxian/conxian-gateway/commit/b41ddc82585650fd0a2b996a1afe8f0883c93e47))
* **promotion:** unblock auto-promotion from the acceptance harness fixture token ([33084da](https://github.com/Conxian/conxian-gateway/commit/33084da2e16f4561fce5ff288faf97d453c4edb8))
* **release:** accept the release-please changelog heading ([134537a](https://github.com/Conxian/conxian-gateway/commit/134537ad62d82846c645fdd48a083b65adb9ff07))
* **release:** pin the shared standard with artifact staging ([2203915](https://github.com/Conxian/conxian-gateway/commit/2203915b998e0fd478e0613ada2fb0c7a190dac7))
* **release:** pin the shared standard with artifact staging ([41512b8](https://github.com/Conxian/conxian-gateway/commit/41512b8b22e3145ac46f219faa989a8384954da1))
* **release:** pin the shared standard with artifact staging ([d2194a6](https://github.com/Conxian/conxian-gateway/commit/d2194a688ceebd5dfbaa6bbcd11dfd86632efb30))
* **release:** pin the shared standard with artifact staging ([c3a7189](https://github.com/Conxian/conxian-gateway/commit/c3a718906cd04f943e298a37247346640a832f12))
* **release:** pin the shared standard with artifact staging ([ee3f77f](https://github.com/Conxian/conxian-gateway/commit/ee3f77f930a61aef15fe42f3026da2058de8311a))
* **release:** pin the shared standard with artifact staging ([f1ef6d4](https://github.com/Conxian/conxian-gateway/commit/f1ef6d4beeb9e2d44dd1aaf030cbf5b33442a256))
* **risc0:** fail closed instead of accepting simulated proofs ([f98dd16](https://github.com/Conxian/conxian-gateway/commit/f98dd165f8d8d5e1386b134f1407884539aac38d))
* **risc0:** fail closed when no real verifier is configured ([0e1211e](https://github.com/Conxian/conxian-gateway/commit/0e1211e4c1c7eb0ca6f052da99238d913608ea27)), refs [#1055](https://github.com/Conxian/conxian-gateway/issues/1055)
* **scripts:** refresh refs after push; note staged/dev are PR-only ([#1394](https://github.com/Conxian/conxian-gateway/issues/1394)) ([431d5dc](https://github.com/Conxian/conxian-gateway/commit/431d5dcc817fd67158e752b67ecb2934a1030f55))
* **secret-scan:** remove the finding instead of pinning its line number ([bfe76c6](https://github.com/Conxian/conxian-gateway/commit/bfe76c6b4b054f2214e7a6c60d1c9454b59e0bdb))
* **security:** authenticate and tenant-scope /api/v1/billing/balance ([#1398](https://github.com/Conxian/conxian-gateway/issues/1398)) ([3e6dee2](https://github.com/Conxian/conxian-gateway/commit/3e6dee278383649b5605e94164abd700d10fd8dc))
* **security:** bump ecdsa 0.17.0 -&gt; 0.17.1 (RUSTSEC-2026-0675 P-521 nonce-reuse key disclosure) ([fa9821f](https://github.com/Conxian/conxian-gateway/commit/fa9821f55eecb6f0a170a30716a0873335548a83))
* **security:** bump ecdsa to 0.17.1 (RUSTSEC-2026-0675 P-521 key disclosure); drop ignore ([1613f15](https://github.com/Conxian/conxian-gateway/commit/1613f151ada69ea35ca70a2af6236a8c1479b809))
* **security:** ignore RUSTSEC-2026-0675 (chrono unmaintained) ([77394f6](https://github.com/Conxian/conxian-gateway/commit/77394f63f5e4d0e226cdf59fef284d5027e6d984))
* **security:** ignore RUSTSEC-2026-0675 (chrono unmaintained) ([12ed493](https://github.com/Conxian/conxian-gateway/commit/12ed49380749718d2574636ffed80cb70ea822dd))
* **signing:** route MuSig2 aggregation through the SDK ([0a54c9b](https://github.com/Conxian/conxian-gateway/commit/0a54c9b9ad4cc28c61c81af6019adddc3242e3e1))
* **stacks:** stop contract_bridge claiming signing it does not do ([cf268bb](https://github.com/Conxian/conxian-gateway/commit/cf268bb3a4d9ad5b1746834ce6d53f283d122f6f))

## [Unreleased]

### Added
- Publish the Gateway's Core-consumer capability declaration (`internal/api/tests/fixtures/capability/consumer_declaration.json`, generated from Core's `consumer_declaration_template`) with a fail-closed validation test, and advance the `lib-conxian-core` pin to the merged `dev` commit carrying the versioned contract (`f1b6519`, Core #440).

- Align CLI-generated templates with startup secret, API-port and persistent-state contracts; require explicit image selection, keep credentials out of Compose, bind locally by default and preserve existing files/symlinks with private Unix permissions (#466, Business #1411).

### Fixed
- `conxian-cli doctor` now validates the client's actual `.env.production` (or `--env-file`) instead of the compile-time template, so a completed install can pass its own preflight; problems are reported by key only, never by value (Business #1411).
- Bind startup-secret documentation to the runtime/preflight contract, add an environment-independent contract description, and distinguish CLI configuration/liveness checks from connectivity and deployment readiness (#466; Business #1411/#1423).
- Align installer/runtime startup authentication on `API_TOKEN`, retain absence-only legacy token compatibility, and keep preflight/deployment declarations consistent without replacing current runtime behavior (#544).

### Added

- Add payment control (P16) — a payment-level maker-checker with separation of duties, a configurable approval quorum and an ordered audit trail — and reference-matched collections (P17) — deterministic per-payer references, idempotent inbound matching and a per-tenant statement. Mounted only when `PAYMENT_CONTROL_ENABLED` is set; the store is process-local and in memory (Gateway #1003).
- `conxian-cli start` launches the stack with `docker compose up` (fails closed, naming missing keys, when the install is not ready or Docker is unavailable) instead of printing instructions; `--dry-run` prints the exact command, `--foreground` runs attached (Business #1411).
- `conxian-cli status --json` emits one machine-readable object; `conxian-cli logs [--follow] [-n <lines>]` streams container logs; `conxian-cli completion bash|zsh|fish` emits a shell completion script (Business #1411).
- Create the Stitch Express hosted checkout server-side (token exchange + payment
  link, integer ZAR minor units, sanitised merchant reference) instead of a static
  redirect URL; require `STITCH_CLIENT_ID`/`STITCH_CLIENT_SECRET` when `STITCH_MODE`
  is enabled and verify Svix webhook signatures in constant time (Gateway #466;
  Business #1390).

- Consumed the immutable Core billing catalog/shared legacy rates and SDK provider-policy hardening, preserving MRR calculations and separating configuration from paid entitlement. Added golden calculation and dependency conformance checks (Business #1343/#1390).
- Offline, versioned ERP journal previews in `@conxian/client-sdk`, with exact debit/credit validation, separate asset/accounting units, source references and deterministic scope/payload digests. Previews grant no posting or verification authority.
- Implemented Bitcoin L1 Merkle Proof Verification (`verify_bitcoin_merkle_proof`) in `internal/engine/src/stacks/sbtc.rs` for sBTC peg-in/out transaction validation (G-SB3).
- Implemented SWIFT `camt.053` OData v4 ERP Webhook Callback Synchronization (Candidate T / G-TR1) in `internal/api/src/camt.rs`, providing `ODataV4CallbackPayload` serialization, `dispatch_odata_v4_webhook` HTTP callback delivery using `minreq` inside `spawn_blocking`, and full test coverage.
- Comprehensive audit and research expansion across all gaps, candidates (Candidates Q, R, S, T), and knowledge base documents (`docs/research/CANDIDATE_MATRIX.md`, `docs/research/KNOWLEDGE_MAP.md`, `docs/research/OPPORTUNITY_MAP_AND_EXPANSION.md`, and `docs/research/GAP_ANALYSIS_2026-09-06.md`).
- Added Machine Economy & DePIN peaq DLT TypeScript interfaces (`MachineIdentityPayload`, `MachineRwaAttestation`, `DePinSettlementRequest`, `DePinSettlementResponse`) and SWIFT ISO 20022 `camt.053` Bank Treasury Reporting interfaces (`Camt053StatementRequest`, `Camt053StatementResponse`) to `@conxian/schemas` (Candidates R & T).
- Expanded `@conxian/client-sdk` (`ConxianClient`) with typed API methods (`resolveMachineIdentity`, `verifyMachineRwaAttestation`, `settleDePinMachinePayment`, `generateCamt053Statement`) and added unit test coverage in `index.test.ts`.
- Added Client-Side Wasm UCV-1 Verification schemas (`WasmUcvProofPayload`, `WasmUcvVerificationResult`) to `@conxian/schemas` and implemented local zero-trust state proof verification (`verifyStateProofLocal`) in `@conxian/client-sdk` with full Vitest unit test coverage (Candidate Q).
- Implemented BRICS mBridge & CIPS Cross-Border Settlement Engine (Candidate P / G-B6 / G-FI3) featuring `MBridgeAdapter::verify_mbridge_dlt_attestation` in `internal/engine/src/brics_adapter.rs`, payload validation in `internal/compliance/src/zkc.rs`, `/api/v1/ingress/mbridge` API route, and E2E integration tests in `brics_mbridge_tests.rs`.
- Implemented Canton Daml ACS state translation adapter (`translate_canton_state` / Candidate J / G-C4) in `internal/api/src/handlers.rs` and `pkg/conxian-core`, adding Daml contract ID verification, state root hash computation via SHA-256 (`daml_contract_id` + `template_name` + optional `payload_json`), and UCR URI translation (`ucr:canton:<domain>:<contract_id>`).
- Updated `@conxian/client-sdk` and `@conxian/schemas` with `translateCantonState` and supporting TypeScript interfaces (`CantonStateTranslationRequest`, `CantonStateTranslationResponse`, `UniversalContractRef`).
- Expanded strategic research in `SOVEREIGN_SHARDING_VERIFICATION.md`, `CANTON_NETWORK_AND_MACHINE_ECONOMY_RESEARCH.md`, `CANDIDATE_MATRIX.md`, and `GAP_ANALYSIS_AND_SCORING.md` covering BitVM3 recursive proof efficiency targets, Canton Daml ACS mapping specs, and BRICS mBridge validator node requirements.
- Implemented ISO 20022 XML Schema Validation & XSD structure hardening (`validate_iso20022_xml_structure`) in `internal/compliance/src/zkc.rs` (G-FI1).
- Added XML structure, namespace verification (pacs.008, pacs.009, camt), and syntax error checks for ISO 20022 ingress normalization.
- Added comprehensive unit tests in `zkc_iso20022_tests` and updated research knowledge base (`GAP_ANALYSIS_2026-08-07.md`, `CANDIDATE_MATRIX.md`).

## [v0.1.5] - 2026-08-07

### Added

- Implemented 7 missing Python validation scripts in `scripts/` to close CI coverage gaps (CON-1322).
- Created `docs/audit/GAP_ANALYSIS_AND_SCORING.md` for prioritized risk management.
- Added `docs/research/OPPORTUNITY_MAP_AND_EXPANSION.md` covering BitVM3 and local-first verification.
