import { messages, render } from "./form.mjs"

const MiB = 1024 * 1024
const maxAttachmentBytes = 20 * MiB
const maxRequestBytes = maxAttachmentBytes + 64 * 1024
const format = {
	png: [
		"image/png",
		5 * MiB,
		(b) => [137, 80, 78, 71, 13, 10, 26, 10].every((v, i) => b[i] === v),
	],
	jpg: [
		"image/jpeg",
		5 * MiB,
		(b) => b[0] === 255 && b[1] === 216 && b[2] === 255,
	],
	mp4: ["video/mp4", 18 * MiB, isMp4Container],
	mov: ["video/quicktime", 18 * MiB, isMp4Container],
}
format.jpeg = format.jpg

class FormError extends Error {
	constructor(key, status = 400) {
		super(key)
		this.status = status
	}
}

function isMp4Container(bytes) {
	return (
		bytes.length >= 12 &&
		String.fromCharCode(...bytes.subarray(4, 8)) === "ftyp"
	)
}

function page(locale, options, status = 200) {
	return new Response(render(messages[locale], options), {
		status,
		headers: {
			"Content-Type": "text/html; charset=utf-8",
			"Cache-Control": "no-store",
			"Content-Security-Policy":
				"default-src 'none'; script-src https://challenges.cloudflare.com; frame-src https://challenges.cloudflare.com; connect-src https://challenges.cloudflare.com; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
			"Referrer-Policy": "same-origin",
			"X-Content-Type-Options": "nosniff",
			...(status === 429 ? { "Retry-After": "60" } : {}),
		},
	})
}

async function readForm(request) {
	const contentType = request.headers.get("Content-Type") ?? ""
	if (!/^multipart\/form-data;/i.test(contentType) || !request.body) {
		throw new FormError("invalid")
	}
	if (Number(request.headers.get("Content-Length")) > maxRequestBytes) {
		throw new FormError("tooLarge", 413)
	}

	let size = 0
	const reader = request.body.getReader()
	const bounded = new ReadableStream({
		async pull(controller) {
			const { value, done } = await reader.read()
			if (done) {
				controller.close()
				return
			}
			size += value.byteLength
			if (size > maxRequestBytes) {
				controller.error(new FormError("tooLarge", 413))
				await reader.cancel()
				return
			}
			controller.enqueue(value)
		},
		cancel: (reason) => reader.cancel(reason),
	})
	try {
		return await new Response(bounded, {
			headers: { "Content-Type": contentType },
		}).formData()
	} catch {
		if (size > maxRequestBytes) throw new FormError("tooLarge", 413)
		throw new FormError("invalid")
	}
}

function readText(form, name, max) {
	const value = form.get(name)
	return typeof value === "string" ? value.trim().slice(0, max + 1) : ""
}

async function verifyTurnstile(token, secret, hostname) {
	if (!token || token.length > 2048) throw new FormError("challenge")
	const response = await fetch(
		"https://challenges.cloudflare.com/turnstile/v0/siteverify",
		{
			method: "POST",
			body: new URLSearchParams({ secret, response: token }),
			signal: AbortSignal.timeout(5000),
		}
	)
	if (!response.ok) throw new Error("Turnstile verification unavailable")
	const result = await response.json()
	if (
		!result.success ||
		result.hostname !== hostname ||
		result.action !== "feedback"
	) {
		throw new FormError("challenge")
	}
}

async function checkFiles(form) {
	const files = form
		.getAll("attachments")
		.filter(
			(file) =>
				file !== "" && !(file instanceof File && !file.name && file.size === 0)
		)
	if (files.length > 3) throw new FormError("tooMany")
	let total = 0
	const attachments = []
	for (const file of files) {
		if (!(file instanceof File) || file.size === 0)
			throw new FormError("fileType")
		const extension = /\.([a-z0-9]+)$/i.exec(file.name)?.[1].toLowerCase()
		if (!Object.hasOwn(format, extension)) throw new FormError("fileType")
		const [type, limit, matches] = format[extension]
		total += file.size
		if (file.size > limit || total > maxAttachmentBytes)
			throw new FormError("tooLarge", 413)
		if (!matches(new Uint8Array(await file.slice(0, 12).arrayBuffer()))) {
			throw new FormError("fileType")
		}
		const name = file.name.replace(/[\p{Cc}/\\]/gu, "_").slice(0, 180)
		attachments.push({ file, name, type, extension })
	}
	return attachments
}

async function storeReport(bucket, fields, files) {
	const id = crypto.randomUUID()
	const receivedAt = new Date().toISOString()
	const prefix = `reports/${receivedAt.slice(0, 10)}/${id}`
	const attachments = []
	try {
		for (const { file, name, type, extension } of files) {
			const key = `${prefix}/${attachments.length + 1}.${extension}`
			attachments.push({ key, name, type, size: file.size })
			await bucket.put(key, file, {
				httpMetadata: {
					contentType: "application/octet-stream",
					contentDisposition: "attachment",
				},
			})
		}
	} catch (error) {
		await bucket.delete(attachments.map(({ key }) => key)).catch(() => {})
		throw error
	}
	// 添付をすべて保存してから、受付完了を示す report.json を書く。
	await bucket.put(
		`${prefix}/report.json`,
		JSON.stringify({ id, receivedAt, ...fields, attachments }),
		{
			httpMetadata: { contentType: "application/json" },
		}
	)
	return id
}

export default {
	async fetch(request, env) {
		const url = new URL(request.url)
		const locale = url.searchParams.get("lang") === "en" ? "en" : "ja"
		if (url.pathname !== "/") return new Response(null, { status: 404 })
		const options = { siteKey: env.TURNSTILE_SITE_KEY }
		if (request.method === "GET") return page(locale, options)
		if (request.method !== "POST") {
			return new Response(null, {
				status: 405,
				headers: { Allow: "GET, POST" },
			})
		}

		try {
			if (request.headers.get("Origin") !== url.origin)
				throw new FormError("invalid", 403)
			const ip = request.headers.get("CF-Connecting-IP")
			if (!ip) throw new FormError("invalid", 403)
			const rate = await env.SUBMISSIONS.limit({ key: ip })
			if (!rate.success) throw new FormError("rateLimited", 429)
			const form = await readForm(request)
			const kind = form.get("kind") === "feature" ? "feature" : "bug"
			const title = readText(form, "title", 120)
			const details = readText(form, "details", 4000)
			options.fields = {
				kind,
				title: title.slice(0, 120),
				details: details.slice(0, 4000),
			}
			if (
				!["bug", "feature"].includes(form.get("kind")) ||
				!title ||
				title.length > 120 ||
				!details ||
				details.length > 4000
			) {
				throw new FormError("invalid")
			}

			await verifyTurnstile(
				readText(form, "cf-turnstile-response", 2048),
				env.TURNSTILE_SECRET,
				url.hostname
			)
			const files = await checkFiles(form)
			const id = await storeReport(env.REPORTS, { kind, title, details }, files)
			return page(locale, { id }, 201)
		} catch (error) {
			if (error instanceof FormError) {
				return page(locale, { ...options, error: error.message }, error.status)
			}
			return page(locale, { ...options, error: "unavailable" }, 503)
		}
	},
}
