import assert from "node:assert/strict"
import { test } from "node:test"
import worker from "./worker.mjs"

const origin = "https://feedback.example.workers.dev"
const png = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10])
const mp4 = new Uint8Array([
	0, 0, 0, 24, 102, 116, 121, 112, 105, 115, 111, 109,
])

function environment(t, verification = {}) {
	const objects = new Map()
	const verify = t.mock.method(globalThis, "fetch", async (url, { body }) => {
		assert.equal(
			url,
			"https://challenges.cloudflare.com/turnstile/v0/siteverify"
		)
		assert.equal(body.get("secret"), "test-secret")
		assert.equal(body.get("response"), "test-challenge")
		return Response.json({
			success: true,
			hostname: new URL(origin).hostname,
			action: "feedback",
			...verification,
		})
	})
	const env = {
		TURNSTILE_SITE_KEY: "test-site-key",
		TURNSTILE_SECRET: "test-secret",
		SUBMISSIONS: { limit: async () => ({ success: true }) },
		REPORTS: {
			async put(key, value, options) {
				objects.set(key, { value, options })
			},
			async delete(keys) {
				for (const key of keys) objects.delete(key)
			},
		},
	}
	return { env, objects, verify }
}

function fields() {
	const form = new FormData()
	form.set("kind", "bug")
	form.set("title", "保存できない")
	form.set("details", "保存するボタンを押すとエラーが出ます。")
	form.set("cf-turnstile-response", "test-challenge")
	return form
}

function submit(env, body, headers = {}) {
	return worker.fetch(
		new Request(origin, {
			method: "POST",
			headers: { Origin: origin, "CF-Connecting-IP": "192.0.2.10", ...headers },
			body,
		}),
		env
	)
}

test("受付フォームを表示し、R2 のオブジェクトを公開しない", async (t) => {
	const { env } = environment(t)
	const reply = await worker.fetch(new Request(`${origin}/?lang=en`), env)
	assert.equal(reply.status, 200)
	assert.equal(reply.headers.get("Cache-Control"), "no-store")
	const html = await reply.text()
	assert.match(html, /Bug reports and feature requests/)
	assert.match(html, /enctype="multipart\/form-data"/)
	assert.match(html, /data-sitekey="test-site-key"/)
	assert.doesNotMatch(html, /test-secret/)
	assert.equal(
		(await worker.fetch(new Request(`${origin}/reports/report.json`), env))
			.status,
		404
	)
})

test("画像と動画を別々に保存し、受付番号を返す", async (t) => {
	const { env, objects } = environment(t)
	const form = fields()
	form.append(
		"attachments",
		new File([png], "screen.png", { type: "image/png" })
	)
	form.append(
		"attachments",
		new File([mp4], "screen.mp4", { type: "video/mp4" })
	)

	const reply = await submit(env, form)
	assert.equal(reply.status, 201)
	const keys = [...objects.keys()]
	assert.equal(keys.length, 3)
	assert.match(
		keys[2],
		/^reports\/\d{4}-\d{2}-\d{2}\/[a-f0-9-]+\/report\.json$/
	)
	const report = JSON.parse(objects.get(keys[2]).value)
	assert.match(await reply.text(), new RegExp(report.id))
	assert.equal(report.kind, "bug")
	assert.equal(report.title, "保存できない")
	assert.deepEqual(report.attachments, [
		{ key: keys[0], name: "screen.png", type: "image/png", size: png.length },
		{ key: keys[1], name: "screen.mp4", type: "video/mp4", size: mp4.length },
	])
	assert.equal(
		objects.get(keys[0]).options.httpMetadata.contentDisposition,
		"attachment"
	)
	assert.deepEqual(
		new Uint8Array(await objects.get(keys[1]).value.arrayBuffer()),
		mp4
	)
	assert.doesNotMatch(JSON.stringify(report), /192\.0\.2\.10|test-challenge/)
})

test("添付を選ばず、機能リクエストを送れる", async (t) => {
	const { env, objects } = environment(t)
	const form = fields()
	form.set("kind", "feature")
	form.append("attachments", new File([], ""))

	assert.equal((await submit(env, form)).status, 201)
	assert.equal(objects.size, 1)
	const report = JSON.parse([...objects.values()][0].value)
	assert.equal(report.kind, "feature")
	assert.deepEqual(report.attachments, [])
})

test("拡張子だけを変えた添付を拒否し、入力を安全に再表示する", async (t) => {
	const { env, objects } = environment(t)
	const form = fields()
	form.set("details", "</textarea><script>alert(1)</script>")
	form.append(
		"attachments",
		new File(["plain text"], "screen.png", { type: "image/png" })
	)
	const reply = await submit(env, form)
	assert.equal(reply.status, 400)
	const html = await reply.text()
	assert.doesNotMatch(html, /<script>alert/)
	assert.match(html, /&lt;script&gt;alert/)
	assert.equal(objects.size, 0)
})

test("サイズを申告しないリクエストでも上限で読み取りを止める", async (t) => {
	const { env, objects, verify } = environment(t)
	let chunks = 0
	const body = new ReadableStream({
		pull(controller) {
			chunks += 1
			controller.enqueue(new Uint8Array(1024 * 1024))
			if (chunks === 50) controller.close()
		},
	})
	const reply = await worker.fetch(
		new Request(origin, {
			method: "POST",
			headers: {
				Origin: origin,
				"CF-Connecting-IP": "192.0.2.10",
				"Content-Type": "multipart/form-data; boundary=example",
			},
			body,
			duplex: "half",
		}),
		env
	)
	assert.equal(reply.status, 413)
	assert.ok(chunks < 50)
	assert.equal(objects.size, 0)
	assert.equal(verify.mock.callCount(), 0)
})

test("上限に達した送信と別サイトからの送信を拒否する", async (t) => {
	const { env, objects, verify } = environment(t)
	env.SUBMISSIONS.limit = async () => ({ success: false })
	const reply = await submit(env, fields())
	assert.equal(reply.status, 429)
	assert.equal(reply.headers.get("Retry-After"), "60")
	assert.equal(
		(await submit(env, fields(), { Origin: "https://other.example" })).status,
		403
	)
	assert.equal(objects.size, 0)
	assert.equal(verify.mock.callCount(), 0)
})

test("別のホストで発行された Turnstile トークンを拒否する", async (t) => {
	const { env, objects } = environment(t, { hostname: "other.example" })
	assert.equal((await submit(env, fields())).status, 400)
	assert.equal(objects.size, 0)
})

test("添付の保存に失敗したら、途中までの添付を消して受付番号を返さない", async (t) => {
	const { env, objects } = environment(t)
	const put = env.REPORTS.put
	env.REPORTS.put = async (key, value, options) => {
		if (key.endsWith(".mp4")) throw new Error("storage is unavailable")
		await put(key, value, options)
	}
	const form = fields()
	form.append("attachments", new File([png], "screen.png"))
	form.append("attachments", new File([mp4], "screen.mp4"))
	const reply = await submit(env, form)
	assert.equal(reply.status, 503)
	assert.doesNotMatch(await reply.text(), /受付番号/)
	assert.equal(objects.size, 0)
})
