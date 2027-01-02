import 'dart:async';
import 'dart:isolate';

enum BlockKind { paragraph, code }

/// Immutable paragraph or fenced code block produced either statically from a
/// published turn or incrementally as a streaming turn closes block boundaries.
final class ContentBlock {
  const ContentBlock({
    required this.kind,
    required this.text,
    this.language = '',
    this.sourceStart = 0,
    this.languageStart = 0,
  });

  final BlockKind kind;
  final String text;
  final String language;
  // UTF-16 positions in the original answer, independent of row indices.
  // Equality describes the rendered content, not its location in the source.
  final int sourceStart;
  final int languageStart;

  int sourceOffset(String source, int offset) {
    var result = sourceStart + offset;
    // Markdown consumes CRLF as a single displayed newline. Only inspect
    // line breaks inside this block, never search the whole answer for text.
    var line = text.indexOf('\n');
    while (line >= 0 && line < offset) {
      if (source.startsWith('\r\n', result - offset + line)) result++;
      line = text.indexOf('\n', line + 1);
    }
    return result;
  }

  @override
  bool operator ==(Object other) =>
      other is ContentBlock &&
      other.kind == kind &&
      other.text == text &&
      other.language == language;

  @override
  int get hashCode => Object.hash(kind, text, language);
}

/// Incrementally splits streamed Markdown into immutable frozen blocks plus a
/// bounded active tail so streaming updates never reshape full history text.
final class IncrementalBlockBuffer {
  static const int maxActiveChars = 2048;

  IncrementalBlockBuffer() : _reading = false;

  // The renderer needs one scroll position and copy target per fence and one
  // grid per table. Workers still split long blocks at the usual line limit.
  IncrementalBlockBuffer.forReading() : _reading = true;

  final bool _reading;
  var _frozen = <ContentBlock>[];
  final StringBuffer _activeLines = StringBuffer();
  final StringBuffer _pendingLine = StringBuffer();
  bool _inCode = false;
  String _language = '';
  int _lineStart = 0;
  int? _blockStart;
  bool _emptyFence = false;
  int _languageStart = 0;

  List<ContentBlock> get frozen => _frozen;

  // Leave only the unfinished line, paragraph and fence state for a worker.
  List<ContentBlock> takeFrozen() {
    final result = _frozen;
    _frozen = [];
    return result;
  }

  /// Appends a raw text delta. Returns true if one or more blocks froze.
  bool push(String delta) {
    if (delta.isEmpty) return false;
    final before = _frozen.length;
    var start = 0;
    while (true) {
      final nl = delta.indexOf('\n', start);
      if (nl < 0) {
        _pendingLine.write(delta.substring(start));
        break;
      }
      _pendingLine.write(delta.substring(start, nl));
      var line = _pendingLine.toString();
      final nextStart = _lineStart + line.length + 1;
      _pendingLine.clear();
      if (line.endsWith('\r')) {
        line = line.substring(0, line.length - 1);
      }
      _commitLine(line);
      _lineStart = nextStart;
      start = nl + 1;
    }
    return _frozen.length != before;
  }

  /// Returns the current unclosed tail block, or null if everything is frozen.
  ContentBlock? currentActive() {
    if (_blockStart == null && _pendingLine.isEmpty) return null;
    final String text;
    if (_blockStart == null) {
      text = _pendingLine.toString();
    } else if (_pendingLine.isEmpty) {
      text = _activeLines.toString();
    } else {
      text = '${_activeLines.toString()}\n${_pendingLine.toString()}';
    }
    return ContentBlock(
      kind: _inCode ? BlockKind.code : BlockKind.paragraph,
      text: text,
      language: _inCode ? _language : '',
      sourceStart: _blockStart ?? _lineStart,
      languageStart: _languageStart,
    );
  }

  /// Interpret a pending line (which may itself be a fence) as end of input
  /// without closing the live stream or copying any completed paragraphs.
  List<ContentBlock> previewTail() {
    final line = _pendingLine.toString();
    // Most deltas extend a normal line. Only delimiters, whitespace or a
    // split CRLF need the final-line handling in finish().
    if (line.isEmpty
        ? !_emptyFence
        : !line.endsWith('\r') &&
              line.trim().isNotEmpty &&
              !line.trimLeft().startsWith('```')) {
      return [?currentActive()];
    }
    final tail =
        (_reading
              ? IncrementalBlockBuffer.forReading()
              : IncrementalBlockBuffer())
          .._inCode = _inCode
          .._language = _language
          .._languageStart = _languageStart
          .._lineStart = _lineStart
          .._blockStart = _blockStart
          .._emptyFence = _emptyFence
          .._activeLines.write(_activeLines)
          .._pendingLine.write(_pendingLine)
          ..finish();
    return tail.frozen;
  }

  /// Flushes any trailing unclosed line or block into [frozen].
  void finish() {
    if (_pendingLine.isNotEmpty) {
      var line = _pendingLine.toString();
      _pendingLine.clear();
      if (line.endsWith('\r')) {
        line = line.substring(0, line.length - 1);
      }
      _commitLine(line);
    }
    _freezeActive(
      _inCode ? BlockKind.code : BlockKind.paragraph,
      language: _inCode ? _language : '',
    );
    _inCode = false;
    _language = '';
  }

  void clear() {
    _frozen.clear();
    _activeLines.clear();
    _pendingLine.clear();
    _inCode = false;
    _language = '';
    _lineStart = _languageStart = 0;
    _blockStart = null;
    _emptyFence = false;
  }

  void _commitLine(String line) {
    final trimmed = line.trim();
    if (!_inCode) {
      if (trimmed.startsWith('```')) {
        _freezeActive(BlockKind.paragraph);
        _inCode = true;
        _emptyFence = true;
        _language = trimmed.substring(3).trim();
        _languageStart =
            _lineStart + line.indexOf(_language, line.indexOf('```') + 3);
        return;
      }
      if (trimmed.isEmpty) {
        _freezeActive(BlockKind.paragraph);
        return;
      }
    } else if (trimmed == '```') {
      _freezeActive(BlockKind.code, language: _language);
      _inCode = false;
      _language = '';
      _languageStart = 0;
      return;
    }
    _emptyFence = false;
    if (_blockStart == null) {
      _blockStart = _lineStart;
    } else {
      _activeLines.write('\n');
    }
    _activeLines.write(line);
    if (_activeLines.length >= maxActiveChars &&
        !(_reading &&
            (_inCode || (trimmed.startsWith('|') && trimmed.endsWith('|'))))) {
      _freezeActive(
        _inCode ? BlockKind.code : BlockKind.paragraph,
        language: _language,
      );
    }
  }

  void _freezeActive(BlockKind kind, {String language = ''}) {
    // A blank first line still counts. A fence split at maxActiveChars
    // already emitted its content and must not gain an extra empty block.
    if (_blockStart == null && !_emptyFence) return;
    _frozen.add(
      ContentBlock(
        kind: kind,
        text: _activeLines.toString(),
        language: language,
        sourceStart: _blockStart ?? _lineStart,
        languageStart: _languageStart,
      ),
    );
    _activeLines.clear();
    _blockStart = null;
    _emptyFence = false;
  }
}

List<ContentBlock> parseContentBlocks(String text) {
  if (text.isEmpty) return const [];
  final buffer = IncrementalBlockBuffer()
    ..push(text)
    ..finish();
  return List.unmodifiable(buffer.frozen);
}

/// A one-shot worker transfers the immutable blocks directly on exit. The
/// caller can cancel even while the VM is still starting the isolate.
final class MarkdownBatch {
  static const capacity = 16;

  factory MarkdownBatch(
    List<String> texts, {
    Map<int, IncrementalBlockBuffer> continuations = const {},
  }) {
    if (texts.isEmpty || texts.length > capacity) {
      throw RangeError.range(texts.length, 1, capacity);
    }
    return MarkdownBatch._(List.unmodifiable(texts), continuations);
  }

  MarkdownBatch._(
    List<String> texts,
    Map<int, IncrementalBlockBuffer> continuations,
  ) {
    _port.listen((message) {
      if (message is List<List<ContentBlock>> &&
          message.length == texts.length) {
        _finish(message);
      } else {
        // Do not forward worker error strings that could include source text.
        _fail('Markdown worker exited without a complete result');
      }
    });
    _timeout = Timer(const Duration(seconds: 5), () {
      _fail('Markdown worker timed out');
    });
    unawaited(_start(texts, continuations));
  }

  final _port = ReceivePort();
  final _done = Completer<List<List<ContentBlock>>?>();
  late final Timer _timeout;
  Isolate? _worker;

  /// Null denotes explicit cancellation, never a parse failure.
  Future<List<List<ContentBlock>>?> get result => _done.future;

  Future<void> _start(
    List<String> texts,
    Map<int, IncrementalBlockBuffer> continuations,
  ) async {
    try {
      final worker = await Isolate.spawn(
        _parse,
        (_port.sendPort, texts, continuations),
        onExit: _port.sendPort,
        onError: _port.sendPort,
        debugName: 'flint-markdown',
      );
      if (_done.isCompleted) {
        worker.kill(priority: Isolate.immediate);
      } else {
        _worker = worker;
      }
    } catch (_) {
      _fail('Markdown worker could not start');
    }
  }

  static Never _parse(
    (SendPort, List<String>, Map<int, IncrementalBlockBuffer>) request,
  ) {
    final (reply, texts, continuations) = request;
    final results = <List<ContentBlock>>[];
    for (final (i, text) in texts.indexed) {
      final buffer = continuations[i];
      if (buffer == null) {
        results.add(parseContentBlocks(text));
      } else {
        buffer.push(text);
        buffer.finish();
        results.add(buffer.frozen);
      }
    }
    Isolate.exit(reply, results);
  }

  void _close() {
    _timeout.cancel();
    _port.close();
    _worker?.kill(priority: Isolate.immediate);
    _worker = null;
  }

  void _fail(String reason) {
    if (_done.isCompleted) return;
    _close();
    _done.completeError(StateError(reason));
  }

  void _finish(List<List<ContentBlock>>? blocks) {
    if (_done.isCompleted) return;
    _close();
    _done.complete(blocks);
  }

  void cancel() => _finish(null);
}
