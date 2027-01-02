# Bring your own key and track usage

[Home](../README.md) · **English** · [简体中文](zh-CN/PROTOCOLS.md)

[Setup](#setup) · [Protocols](#supported-protocols) · [Reasoning](#reasoning-effort) · [Streams](#streams-and-tools) · [Images](#images) · [Costs](#usage-and-costs)

## Setup

1. Open **设置 → 厂商与密钥**. Choose the API protocol your provider accepts, even if the model name suggests a different protocol. Enter the base URL and key in separate fields and save.
2. In **模型与费率**, fetch the provider catalog or add the exact model ID manually. Enable the model and select it in **编排与路由**. Test a short text-only prompt first.
3. If you change the protocol or destination, supply the key again. Check the [credential backend](FAQ.md#where-are-my-data-and-keys) if saving fails.

## Supported protocols

| Protocol | Use Case | Default Chat Path | Model Catalog Path |
| --- | --- | --- | --- |
| **OpenAI Chat Completions** | OpenAI & OpenAI-compatible gateways | `/v1/chat/completions` | `/v1/models` |
| **OpenAI Responses** | OpenAI Responses API | `/v1/responses` | `/v1/models` |
| **Anthropic Messages** | Anthropic & compatible proxies | `/v1/messages` | `/v1/models` |
| **Google Gemini** | Google Gemini API & gateways | `/v1beta/models/{model}:streamGenerateContent?alt=sse` | `/v1beta/models` |

Use HTTPS or HTTP on a loopback address. Base URLs reject embedded credentials, query strings and fragments. A bare origin uses the paths above. For a gateway prefix, include any required version in the prefix. For example, OpenAI Chat appends `/chat/completions` to `/gateway/v1`. For Gemini, supply the model ID separately from the collection URL.

## Reasoning effort

If supported, choose Off, Low, Medium, High or XHigh for the selected model. An unset effort or a model marked as unsupported omits the extra effort setting. A gateway may reject options that its upstream model does not implement.

| Protocol | Request behavior |
| --- | --- |
| OpenAI Chat Completions | Maps effort to `reasoning_effort` |
| OpenAI Responses | Uses `reasoning.effort` and requests encrypted reasoning items when enabled |
| Anthropic Messages | Adjusts `thinking.budget_tokens` and the output limit, or disables thinking |
| Google Gemini | Uses a model-specific budget or level in `thinkingConfig` |

## Streams and tools

The daemon decodes server-sent events into text, reasoning, tool calls, usage and finish states. Tool rounds retain call IDs and protocol-specific data such as thought signatures. Some transport failures and output limits allow bounded retries or continuation. If a stream ends unexpectedly, check the task state and recorded changes before trying again.

## Images

In the Windows model composer, paste a copied image file or screenshot with `Ctrl+V` and include a text prompt. The read-only CLI adapter accepts text only. The desktop accepts up to four PNG, JPEG or WebP images per turn, each at most 10 MiB. Use a model with vision support and remove private details before sending. The selected provider receives the images.

## Usage and costs

Flint orders workspace rules and tool schemas consistently and can send prompt-caching hints to supported official endpoints. Cache hits and token counts depend on provider reports. Click the [usage meter](USER_GUIDE.md#models-and-context) to compare roles, or run `flint usage SESSION` for totals.

The daemon uses decimal arithmetic. The following calculation uses prices per million tokens.

```text
total_input  = uncached_input + cache_read + cache_write
native_cost  = (uncached_input * input_price + cache_read * cache_read_price
                + cache_write * cache_write_price + total_output * output_price) / 1,000,000
display_cost = native_cost * exchange_rate * multiplier
```

The current desktop routes use USD and an exchange rate of 1. Check the upstream model ID against the built-in reference rates. Some rates depend on context length. For gateway-specific prices, enable custom pricing and verify the multiplier. Missing rates can leave costs unknown. Use your provider's invoice for billing.

## Budget reminders

In **设置 → 预算与上下文**, enter a positive USD amount with up to six decimal places for each session or for the day. Leave either field blank to remove that limit. Set the context warning separately and choose **保存预算**.

- With **发送前确认费用** enabled, the desktop asks before the next model message once known spending reaches 85% of either limit. A running turn continues. The prompt does not apply to external CLI launches or enforce a provider spending cap.
- The daily total covers requests recorded since midnight UTC across sessions. It can differ from [`flint usage --days 1`](CLI.md#usage-reports), which selects turns started in the last 24 hours. Refresh **今日费用** and check for unpriced requests. A partial total includes only known USD amounts.
- The session reminder in the usage meter lasts for the current app run and requires complete USD totals. If a reminder is missing, check the saved limits and model rates before sending more work.
