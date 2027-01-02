import 'package:flutter/foundation.dart' show listEquals;

import '../generated/protocol.dart';

final _loopback = RegExp(
  r'^(http://(?:127\.0\.0\.1|\[::1\]):)([0-9]{1,5})(/[A-Za-z0-9:/._~\[\]-]*)$',
);

String _programPath(String path) {
  if (path.startsWith('/')) return path;
  const prefix = r'\\?\';
  if (path.startsWith(prefix)) path = path.substring(prefix.length);
  return path.replaceAll('/', r'\');
}

/// Give actionable feedback before opening a review connection. Only the
/// daemon can inspect the binary, normalize the endpoint and issue a review.
String? mcpDraftError(McpServer draft) {
  if (!RegExp(r'^[A-Za-z0-9-]{1,20}$').hasMatch(draft.id)) {
    return '服务 ID 需为 1 至 20 个字符，只能使用英文字母、数字和连字符';
  }
  if (draft.endpoint case final endpoint?) {
    if (draft.program.isNotEmpty || draft.arguments.isNotEmpty) {
      return '回环 SSE 只需填写地址，请清空程序和固定参数';
    }
    final match = _loopback.firstMatch(endpoint);
    if (match == null || endpoint.length > 2048) {
      return '请填写本机 MCP 回环地址，例如 http://127.0.0.1:8787/sse，须含端口和路径，不含凭据、查询参数或片段';
    }
    final port = int.parse(match[2]!);
    if (port < 1 || port > 65535) return '回环端口应在 1 至 65535 之间';
    if (endpoint.split('/').any((s) => s == '.' || s == '..')) {
      return '回环地址请填写实际路径，去掉单独的 . 或 .. 路径段';
    }
    return null;
  }

  // The daemon can be on a different platform from the desktop.
  if (draft.program.contains('<MCP>') ||
      !RegExp(r'^(?:/(?!/)|[A-Za-z]:\\)')
          .hasMatch(_programPath(draft.program))) {
    return '请用可信 MCP 程序的本地绝对路径替换整行，包括示例文件名';
  }
  if (draft.arguments.length > 32) return '固定参数最多 32 个，请按空格分隔';
  for (final arg in draft.arguments) {
    if (arg.toLowerCase().contains('token') || arg == '..') {
      return '固定参数不能为 .. 或包含 token（不区分大小写），请勿填写凭据';
    }
    if (!RegExp(r'^[A-Za-z0-9_.-]{1,256}$').hasMatch(arg)) {
      return '每个固定参数限 1 至 256 个字符，只能使用英文字母、数字、连字符、下划线和句点';
    }
  }
  return null;
}

/// Match the submitted draft, allowing the daemon to expand a Windows path
/// prefix or strip leading zeros from the port. The daemon verifies the digest.
bool matchesMcpReview(McpServer draft, DesktopReplyMcpApproval review) {
  final server = review.server;
  if (review.requestId.trim().isEmpty ||
      review.risk.trim().isEmpty ||
      !RegExp(r'^[a-f0-9]{64}$').hasMatch(review.digest) ||
      server.id != draft.id ||
      server.workspaceId != draft.workspaceId ||
      server.readOnly != draft.readOnly ||
      !listEquals(server.arguments, draft.arguments)) {
    return false;
  }
  final endpoint = draft.endpoint;
  if (endpoint == null) {
    return server.endpoint == null &&
        _programPath(server.program) == _programPath(draft.program);
  }
  final match = _loopback.firstMatch(endpoint);
  return server.program.isEmpty &&
      match != null &&
      server.endpoint == '${match[1]}${int.parse(match[2]!)}${match[3]}';
}
