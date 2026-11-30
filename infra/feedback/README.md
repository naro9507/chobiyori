# バグ報告・機能リクエストの受付

帳日和のヘルプから Cloudflare Worker のフォームを開く。利用者はログインせず、種類・件名・詳細と、任意で画像や動画を送信できる。Cloudflare が発行する `workers.dev` の URL を使うため、独自ドメインは不要。回答と添付の保存先は非公開の R2 バケット。Terraform が Worker、デプロイ、Turnstile、R2 バケットと有効期限を管理する。

## デプロイ

1. Cloudflare アカウントで R2 を利用できるようにし、Workers 設定でアカウントの `workers.dev` サブドメインを確認する。まだ発行していなければ、同じ画面で作成する。
2. 対象アカウントだけに有効な Cloudflare API トークンを作り、安全な方法でシェルの `CLOUDFLARE_API_TOKEN` に渡す。Workers Scripts、Workers R2 Storage、Turnstile Sites の書き込み権限を付ける。
3. Terraform 1.13 以上を使い、リポジトリのルートで次を実行する。

   ```sh
   export TF_VAR_cloudflare_account_id='<Cloudflare のアカウント ID>'
   export TF_VAR_workers_subdomain='<workers.dev の前のアカウント固有名>'
   terraform -chdir=infra/feedback init
   terraform -chdir=infra/feedback plan -out=feedback.tfplan
   terraform -chdir=infra/feedback apply feedback.tfplan
   terraform -chdir=infra/feedback output -raw feedback_form_url
   ```

   状態ファイルには Turnstile の秘密鍵が含まれる。複数人で管理する場合はアクセス制御と暗号化を設定した共有バックエンドを使う。状態ファイルや保存したプランは Git に置かない。Cloudflare API トークンは環境変数で渡す。
4. `feedback_form_url` の出力を GitHub Actions のリポジトリ変数 `VITE_CHOBIYORI_FEEDBACK_FORM_URL` に設定してアプリをビルドする。初回はアプリのヘルプからフォームを開き、ログアウト状態でサンプル画像と動画を添付して送信し、運営者が R2 で両方を開けることを確認する。

## 受付の確認

1. Cloudflare Dashboard の **R2 Object Storage** で、Terraform の出力 `reports_bucket` のバケットを開く。
2. `reports/YYYY-MM-DD/<受付番号>/report.json` に種類・件名・詳細・添付の一覧がある。日付は UTC。添付は同じフォルダにある。受信済みの報告は `report.json` が目印。
3. 対応を GitHub で追う場合は、報告を確認し、公開してよい内容だけを Issue に転記する。

1 回につき 3 ファイル、合計 20 MiB まで。PNG・JPEG は各 5 MiB、MP4・MOV は各 18 MiB まで。Turnstile は送信時に Worker で検証し、送信回数は Cloudflare の拠点ごとに IP 当たり 1 分 5 回まで。回答と添付は初期設定で 90 日後に削除される。保存日数は `retention_days` で変更できる。

## ローカルでの検証

```sh
node --test infra/feedback/worker.test.mjs
terraform -chdir=infra/feedback fmt -check -recursive
terraform -chdir=infra/feedback init -backend=false
terraform -chdir=infra/feedback validate
terraform -chdir=infra/feedback test
```

Worker のテストは Turnstile と R2 を差し替える。Terraform テストはクラウドに接続せず、フォームの URL、R2 の公開設定、保存日数を確認する。
