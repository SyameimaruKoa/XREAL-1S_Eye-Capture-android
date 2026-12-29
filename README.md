# XREAL 1S Eye Capture (Android)

XREAL 1S の映像・音声・IMU を Android 端末1台で録画するアプリ（`XREAL Recorder`）である。

## 最優先目標

RAW 以外で保存するファイルは ISO BMFF（ISO/IEC 14496-12）に完全準拠した普通の MP4 とする。Google フォト等、柔軟性の効かないプレーヤーでの再生を最優先とする。

「1回書き込み」とは、DCIM の最終ファイルを1つ作り、そこへ撮影中に追記し続けることである。停止時の `moov` 追記も同じストリームの継続であるため1回のままである。`Android/data` への staging コピーと、停止時の sidecar からの再 mux は RAW 以外で禁止する。

## 保存モード

| モード | 書き込み | 挙動 |
| :--- | :--- | :--- |
| **直接 MP4（デフォルト）** | 1回 | DCIM の最終 fd へ video/audio/メタデータを追記。停止時に末尾へ `moov`。Gyroflow が無パッチで読める |
| fMP4 | 1回 | 先頭 `moov` + `moof`/`mdat` 追記。クラッシュ耐性を優先する場合 |
| RAW → 標準 MP4 | 2回（唯一の例外） | sidecar を書き、停止時に端末内で標準 MP4 を生成 |
| RAW のみ | 1回 | 生データだけ保存。PC で MP4 に復旧する（究極の安全策） |

画質は `720p/30` `1600p/30` `1600p/60` `UVC HEVC (2048×1512)` の4つである。`720p60` はファームウェアが Start を拒否するため仕様外である。

## 出力

- MP4 / `.json` / `.gcsv` は `DCIM/100XREAL/VID_yyyyMMdd_HHmmss.*` とする。
- MP4 は `MediaStore.Video` に登録する。`.json` / `.gcsv` は `MediaStore.Files` が DCIM を拒否するため、SAF で `DCIM/100XREAL` を1回許可して兄弟ファイルとして書く。
- トラック構成:
  - `video`: HEVC / `hvc1`（`hvcC` に VPS/SPS/PPS）
  - `audio`: AAC-LC 48 kHz mono / `mp4a`（`esds` 内の ASC）
  - `metadata`: `bin_data` SampleEntry = `gpmd`、payload = Gyroflow Protobuf。magic は `GyroflowProtobuf`。detect は SampleEntry 名ではなく magic で行う（`gyrf` は Gyroflow 公式ドキュメントの表記であり、FFmpeg の MOV muxer は `gpmd` しか書けない）。
- gyrf サンプルは映像1フレームに1つとする。先頭は `Header` + `FrameMetadata`、以降は `FrameMetadata` のみとする。
- IMU 単位: gyro = rad/s → deg/s（×180/π）、accel = g → m/s²（×9.80665）、timestamp = µs・撮影開始0基準。

## 動作要件

- Android 11（API 30）以上 / `targetSdk 35` / `arm64-v8a`
- USB Host（OTG）、USB Ethernet と UVC Bulk
- 権限: マイク、カメラ、通知、USB、フォアグラウンドサービス

## 使い方

1. APK をインストールし、XREAL 1S を USB-C で接続して権限を許可する。
2. 画質と保存モードを選ぶ（初期値は直接 MP4）。
3. 録画開始ボタンで開始し、停止ボタンで確定する。保存中はアプリを閉じない。
4. `.json` / `.gcsv` を DCIM に置くため、初回のみ「保存先を選ぶ」で `DCIM/100XREAL` を許可する。

## RAW のみで撮った場合の PC 復旧

`adb pull` で `xreal_*.hevc` / `.aac` / `.gcsv` と同名の `.json` を PC へ集め、次を実行する。再エンコードはしない。

```sh
export GYROFLOW_PROTO_INJECT=/path/to/gyroflow_proto_inject
./scripts/mux_raw_on_pc.sh xreal_20261130_023214.hevc \
  xreal_20261130_023214.aac xreal_20261130_023214.gcsv \
  VID_20261130_023214.json VID_20261130_023214.mp4
```

Windows は `scripts/mux_raw_on_pc.ps1 -Hevc ... -Aac ... -Gcsv ... -Json ... -Output ...` を使う。ヘルプは `-h` / `--help`（PowerShell は `-Help`）である。

- AAC sidecar は4バイト長プレフィクス付き raw AAC であるため、ADTS へ変換してから ffmpeg の stream-copy に渡す。
- 解像度・fps は `.json` から読み、`1280,720,30` の決め打ちはしない。
- `gyroflow_proto_inject` は公式ツールである。audio を運ばないため、`ffmpeg -c copy` で先に video+audio の MP4 を作り、そこへ gyrf を注入する。
- 検証は `gyro2bb <出力.mp4>` で `Detected camera: XREAL 1S` を確認する。

`gyroflow_proto_inject` は `app/jni/telemetry-parser/bin/gyroflow_proto_inject` を Rust でビルドして作る。

## ビルド

Gradle は使わない。JDK 21、Android SDK の `aapt2` / `d8` / `zipalign` / `apksigner` を直接呼ぶ。

```sh
export ANDROID_SDK_ROOT=/path/to/android-sdk
./scripts/build.sh          # -h / --help でヘルプ
```

Windows は `.\scripts\build.ps1` を使う。両方とも `build/xreal-recorder.apk` を出力する。

Rust ソースは `app/jni/telemetry-parser/` と `app/jni/ffmpeg-sys-next/` にあり、ビルド成果物の `app/src/main/jniLibs/arm64-v8a/libgyroflow_inject.so` を APK へ同梱する。`ffmpeg-sys-next` は Android クロスコンパイル時の nm パス解決と bindgen の target 指定を修正している。

## リポジトリ構成

- `app/src/com/syameimarukoa/xreal_recorder/`: アプリ本体
- `app/src/main/jniLibs/arm64-v8a/libgyroflow_inject.so`: FFmpeg ベースの muxer
- `app/jni/telemetry-parser/`: Gyroflow Protobuf / GCSV / `gyroflow_proto_inject` の Rust ソース
- `app/jni/ffmpeg-sys-next/`: Android クロスビルド用に修正した依存クレート
- `scripts/build.sh` / `scripts/build.ps1`: APK ビルド
- `scripts/mux_raw_on_pc.sh` / `.ps1`: RAW 復旧
- `scripts/pc_libs/`: AAC→ADTS と GCSV→JSONL の変換ヘルパー
- `docs/HANDOFF_CURRENT.md`: 調査履歴と検証記録

## 音声ミュート解除

<!-- 情報のみ。日本語構成は別途行う。 -->

- 入口: ランチャーの「XREAL 1S 音声ミュート解除」（アイコン: Google Material Symbols `ai_glasses`）、およびメイン画面最下部の「音声ミュート解除」ボタン
- 目的: XREAL 1S を USB イヤホンとして使う
- 原因: グラス内部 `audio_service` の初期値 `host_setMute=1`。`/usrdata/UAC_DEFAULT_NOT_MUTE` が無いと UAC 再生データを破棄する。DP 音声設定ではない（`audio_default_mode=UAC` 実測）
- 適用: HID `exec_shell_cmd`（msgid `0x700b`）で `/usrdata/UAC_DEFAULT_NOT_MUTE` を作成し、`audio_service` 再起動と USB gadget（configfs `g1` の UDC）再列挙を遅延実行する。抜き差し不要
- 除去: `/usrdata/UAC_DEFAULT_NOT_MUTE` を削除する。次回起動から効く
- 永続性: 適用は永続設定。抜き差し・再起動後も有効
- 実測: Fire HD 8 Plus（LineageOS 18.1）で 440Hz 試験音をグラスマイクで -41〜-58dBFS 計測。SC-52C で適用後に再生確認
- 注意: Android の音量キーでは UAC コントロールイベントが送られず、SmartPA が起動しない場合がある
- 実装: `app/src/com/syameimarukoa/xreal_recorder/audiounmute/` に隔離
