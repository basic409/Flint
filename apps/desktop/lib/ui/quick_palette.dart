import 'dart:convert';

import 'package:flutter/widgets.dart';

/// Validate and normalize once per edit, even for large session catalogs.
class PaletteQuery {
  PaletteQuery(String input) : text = input.trim();

  // Keep in sync with storage's search_history. A partial paste must never
  // turn into a different command, so reject overlong input as a whole.
  static const _maxBytes = 256;
  static final _searchable = RegExp(r'[\p{Alphabetic}\p{N}]', unicode: true);
  final String text;
  late final String? error = _validate();
  late final bool canSearchHistory =
      error == null && _searchable.hasMatch(text);
  late final _literal = text.toLowerCase();
  late final _compact = _literal.replaceAll(_whitespace, '');
  late final _isLatin = _latin.hasMatch(_compact);

  String? _validate() {
    if (text.length > _maxBytes || utf8.encode(text).length > _maxBytes) {
      return '搜索内容过长，请缩短后重试。';
    }
    if (text.contains('\u0000')) return '搜索内容含有无效字符，请修改后重试。';
    return null;
  }

  PaletteMatch? match(String label, {List<String> aliases = const []}) {
    if (error != null) return null;
    if (text.isEmpty) return PaletteMatch(label, 0, const []);
    return _match(label, aliases, _literal, _compact, _isLatin);
  }
}

/// UTF-16 ranges in [text], which is either the label or the matched alias.
class PaletteMatch {
  const PaletteMatch(this.text, this.score, this.ranges);

  final String text;
  final int score;
  final List<TextRange> ranges;
}

/// Offline vocabulary for Flint commands and common project / session names.
/// Unknown characters still participate in literal and subsequence searches.
const _pinyin = {
  '新': 'xin',
  '建': 'jian',
  '会': 'hui',
  '话': 'hua',
  '对': 'dui',
  '打': 'da',
  '开': 'kai',
  '设': 'she',
  '置': 'zhi',
  '切': 'qie',
  '换': 'huan',
  '到': 'dao',
  '亮': 'liang',
  '暗': 'an',
  '色': 'se',
  '主': 'zhu',
  '题': 'ti',
  '收': 'shou',
  '起': 'qi',
  '展': 'zhan',
  '左': 'zuo',
  '右': 'you',
  '侧': 'ce',
  '栏': 'lan',
  '关': 'guan',
  '闭': 'bi',
  '检': 'jian',
  '查': 'cha',
  '器': 'qi',
  '界': 'jie',
  '面': 'mian',
  '密': 'mi',
  '度': 'du',
  '舒': 'shu',
  '适': 'shi',
  '紧': 'jin',
  '凑': 'cou',
  '增': 'zeng',
  '大': 'da',
  '减': 'jian',
  '小': 'xiao',
  '重': 'chong',
  '字': 'zi',
  '号': 'hao',
  '体': 'ti',
  '放': 'fang',
  '缩': 'suo',
  '默': 'mo',
  '认': 'ren',
  '工': 'gong',
  '作': 'zuo',
  '区': 'qu',
  '项': 'xiang',
  '目': 'mu',
  '测': 'ce',
  '试': 'shi',
  '代': 'dai',
  '码': 'ma',
  '前': 'qian',
  '后': 'hou',
  '端': 'duan',
  '优': 'you',
  '化': 'hua',
  '修': 'xiu',
  '复': 'fu',
  '文': 'wen',
  '档': 'dang',
  '中': 'zhong',
  '搜': 'sou',
  '索': 'suo',
  '模': 'mo',
  '型': 'xing',
  '终': 'zhong',
  '历': 'li',
  '史': 'shi',
  '常': 'chang',
  '规': 'gui',
  '快': 'kuai',
  '照': 'zhao',
  '与': 'yu',
  '回': 'hui',
  '滚': 'gun',
  '捷': 'jie',
  '键': 'jian',
  '边': 'bian',
  '夜': 'ye',
  '间': 'jian',
};

final _whitespace = RegExp(r'\s+');
final _latin = RegExp(r'^[a-z]+$');
final _boundary = RegExp(r'[^a-zA-Z0-9]');
final _upper = RegExp(r'[A-Z]');

PaletteMatch? matchPalette(
  String label,
  String query, {
  List<String> aliases = const [],
}) => PaletteQuery(query).match(label, aliases: aliases);

/// Prefer contiguous matches, then initials, then ordered subsequences.
/// Each alias competes independently so unrelated keywords cannot form a hit.
PaletteMatch? _match(
  String label,
  List<String> aliases,
  String literal,
  String q,
  bool latin,
) {
  PaletteMatch? best;
  for (final candidate in [label, ...aliases]) {
    if (candidate.isEmpty) continue;
    final chars = candidate.characters.toList();
    final offsets = <int>[];
    final initials = <int>[];
    var hasPinyin = false;
    var offset = 0;
    for (final (i, char) in chars.indexed) {
      offsets.add(offset);
      offset += char.length;
      if (!latin) continue;
      if (char.length == 1 &&
          (i == 0 ||
              _boundary.hasMatch(chars[i - 1]) ||
              (_upper.hasMatch(char) && !_upper.hasMatch(chars[i - 1])))) {
        initials.add(i);
      }
      hasPinyin |= _pinyin.containsKey(char);
    }
    offsets.add(offset);

    void consider(int score, Iterable<int> positions) {
      if (candidate != label) score -= 10;
      if (best != null && best!.score >= score) return;
      final ranges = <TextRange>[];
      for (final index in positions) {
        final start = offsets[index];
        final end = offsets[index + 1];
        if (ranges.isNotEmpty && start <= ranges.last.end) {
          ranges.last = TextRange(start: ranges.last.start, end: end);
        } else {
          ranges.add(TextRange(start: start, end: end));
        }
      }
      best = PaletteMatch(candidate, score, ranges);
    }

    final direct = candidate.toLowerCase().indexOf(literal);
    if (direct >= 0) {
      final first = offsets.indexOf(direct);
      final end = offsets.indexOf(direct + literal.length);
      if (first != -1 && end > first) {
        final score = literal.length == candidate.length
            ? 500
            : first == 0
            ? 420
            : 380;
        consider(score, Iterable.generate(end - first, (i) => first + i));
        if (score == 500) break;
        continue;
      }
    }

    final folded = [for (final c in chars) c.toLowerCase()];
    final positions = <int>[];
    var next = 0;
    for (final c in q.characters) {
      final i = folded.indexOf(c, next);
      if (i < 0) {
        positions.clear();
        break;
      }
      positions.add(i);
      next = i + 1;
    }
    if (positions.isNotEmpty) {
      final gaps = positions.last - positions.first + 1 - positions.length;
      consider(220 - gaps.clamp(0, 100), positions);
      final initialsText = [for (final i in initials) folded[i]].join();
      final at = initialsText.indexOf(q);
      if (at >= 0 && at + q.length <= initials.length) {
        consider(310, initials.getRange(at, at + q.length));
      }
    }

    if (hasPinyin && q.length > 1) {
      final syllables = [for (final c in chars) _pinyin[c] ?? ' '];
      final full = syllables.join();
      final short = [for (final s in syllables) s[0]].join();
      final at = short.indexOf(q);
      if (at >= 0) consider(315, Iterable.generate(q.length, (i) => at + i));
      // Only start at a syllable boundary, e.g. "mi" in "jiemianmidu".
      var start = 0;
      for (final (i, syllable) in syllables.indexed) {
        if (full.startsWith(q, start)) {
          var end = i;
          var length = 0;
          while (length < q.length) {
            length += syllables[end++].length;
          }
          consider(370, Iterable.generate(end - i, (j) => i + j));
          break;
        }
        start += syllable.length;
      }
    }
  }
  return best;
}
