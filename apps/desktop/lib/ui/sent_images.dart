import 'package:flutter/foundation.dart';

import '../generated/protocol.dart';
import '../session_controller.dart';
import 'image_lightbox.dart';

/// HistoryTurn has no attachment payload. Only remember an acknowledged
/// draft in its live session, and bind it to the first matching turn ID.
final class SentImages extends ChangeNotifier {
  static final _sessions = Expando<SentImages>();
  static SentImages of(SessionController session) =>
      _sessions[session] ??= SentImages();

  // A queued prompt may move or be cancelled. Its assigned turn ID is
  // stable even when its eventual turn number is not known yet.
  final _turns = <Object, ImageDraft>{};
  void rememberQueued(String id, List<PendingImage> images) {
    remember(
      ImageDraft(number: 0, prompt: '', hasReferences: false, images: images)
        .._turnId = id,
    );
  }

  void remember(ImageDraft draft) {
    _turns[draft._turnId ?? draft.number] = draft;
    while (_turns.length > 12 ||
        _turns.values.fold(0, (n, item) => n + item.byteCount) >
            40 * 1024 * 1024) {
      _turns.remove(_turns.keys.first);
    }
    notifyListeners();
  }

  List<PendingImage> forTurn(HistoryTurn turn) {
    final draft = _turns[turn.turnId] ?? _turns[turn.number];
    if (draft == null || !draft.matches(turn)) return const [];
    draft._turnId ??= turn.turnId;
    return draft.images;
  }
}

final class ImageDraft {
  ImageDraft({
    required this.number,
    required this.prompt,
    required this.hasReferences,
    required this.images,
  });

  final int number;
  final String prompt;
  final bool hasReferences;
  final List<PendingImage> images;
  String? _turnId;

  int get byteCount => images.fold(0, (sum, image) => sum + image.bytes.length);

  bool matches(HistoryTurn turn) {
    if (_turnId != null) return _turnId == turn.turnId;
    if (!hasReferences) return turn.userText == prompt;
    // The shell places file and quote references after skill invocations.
    return prompt.startsWith('/skill:')
        ? turn.userText.startsWith('$prompt\n\n')
        : turn.userText.endsWith('\n\n$prompt');
  }
}
