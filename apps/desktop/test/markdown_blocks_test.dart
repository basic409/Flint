import 'package:flint/markdown_blocks.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'stream previews accept partial fence markers, blanks and split CRLF',
    () {
      const source =
          'intro\r\n```dart\r\n\r\none\r\n\r\n```\r\n```\r\n```\r\nend';
      final buffer = IncrementalBlockBuffer.forReading();
      final completed = <ContentBlock>[];
      for (var i = 0; i < source.length; i++) {
        buffer.push(source[i]);
        completed.addAll(buffer.takeFrozen());
        final snapshot = [...completed, ...buffer.previewTail()];
        final expected = parseContentBlocks(source.substring(0, i + 1));
        expect(snapshot, expected, reason: 'input length ${i + 1}');
        for (final (j, block) in snapshot.indexed) {
          expect(block.sourceStart, expected[j].sourceStart);
          expect(block.languageStart, expected[j].languageStart);
        }
      }
      expect(completed.map((block) => block.text), ['intro', '\none\n', '']);
      expect(completed[1].sourceStart, source.indexOf('\r\none'));
      expect(completed[2].sourceStart, source.lastIndexOf('```'));
      buffer.clear();
      buffer.push('again');
      expect(buffer.previewTail().single.text, 'again');
    },
  );

  test('a fence closed at the worker limit has no extra empty block', () {
    final code = 'a' * IncrementalBlockBuffer.maxActiveChars;
    final source = '```\n$code\n```\n```\n```';
    expect(parseContentBlocks(source).map((block) => block.text), [code, '']);
  });

  test(
    'background parser preserves fenced blocks and paragraph boundaries',
    () async {
      final source = [
        '说明段落',
        '',
        '```rust',
        for (var i = 0; i < 900; i++) 'let value_$i = $i;',
        '```',
        '',
        '结尾段落',
      ].join('\n');

      final parsed = await MarkdownBatch([source, '短文本']).result;

      expect(parsed, [parseContentBlocks(source), parseContentBlocks('短文本')]);
    },
  );

  test(
    'bounds batches and permits cancellation during isolate startup',
    () async {
      expect(() => MarkdownBatch(List.filled(17, '文')), throwsRangeError);
      expect(() => MarkdownBatch([]), throwsRangeError);
      final job = MarkdownBatch(['段落\n\n' * 10000]);
      job.cancel();
      job.cancel();
      expect(await job.result, isNull);
    },
  );
}
