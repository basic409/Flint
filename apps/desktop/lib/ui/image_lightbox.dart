import 'dart:ui' as ui;

import 'package:flutter/foundation.dart' show SynchronousFuture;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'primitives.dart';
import 'tokens.dart';

final class PendingImage {
  const PendingImage({
    required this.id,
    required this.name,
    required this.mimeType,
    required this.bytes,
  });

  final String id;
  final String name;
  final String mimeType;
  final Uint8List bytes;

  // Read the encoded header once. Thumbnails never decode a full-size bitmap
  // just to show its original dimensions.
  static final _sizes = Expando<Future<Size?>>();
  Future<Size?> get size => _sizes[bytes] ??= _readSize().then((value) {
    // Reuse the dimensions on the first frame of a preview or page change.
    _sizes[bytes] = SynchronousFuture(value);
    return value;
  });

  Future<Size?> _readSize() async {
    final buffer = await ui.ImmutableBuffer.fromUint8List(bytes);
    try {
      final descriptor = await ui.ImageDescriptor.encoded(buffer);
      try {
        return Size(descriptor.width.toDouble(), descriptor.height.toDouble());
      } finally {
        descriptor.dispose();
      }
    } on Exception {
      return null;
    } finally {
      buffer.dispose();
    }
  }

  String details(Size? size) => [
    if (size != null) '${size.width.toInt()} × ${size.height.toInt()}',
    '${(bytes.length / 1024).ceil()} KiB',
  ].join('  ·  ');
}

class ImageThumbChip extends StatefulWidget {
  const ImageThumbChip({
    super.key,
    required this.image,
    required this.onPreview,
    this.onRemove,
  });

  final PendingImage image;
  final VoidCallback onPreview;
  final VoidCallback? onRemove;

  @override
  State<ImageThumbChip> createState() => _ImageThumbChipState();
}

class _ImageThumbChipState extends State<ImageThumbChip> {
  bool _hovered = false;
  bool _focused = false;

  Widget _thumbnail(FlintPalette p) {
    final image = widget.image;
    final alpha = _focused
        ? 1.0
        : _hovered
        ? .48
        : .18;
    const radius = BorderRadius.all(Radius.circular(11));
    return FutureBuilder<Size?>(
      future: image.size,
      builder: (context, snapshot) => Tooltip(
        message: '${image.name}  ·  ${image.details(snapshot.data)}\n点击预览',
        waitDuration: const Duration(milliseconds: 400),
        child: Semantics(
          button: true,
          label: '预览 ${image.name}',
          child: GestureDetector(
            onTap: widget.onPreview,
            child: DecoratedBox(
              position: DecorationPosition.foreground,
              decoration: BoxDecoration(
                borderRadius: radius,
                border: Border.all(color: p.fg.withValues(alpha: alpha)),
              ),
              child: ClipRRect(
                borderRadius: radius,
                child: ColoredBox(
                  color: p.hover,
                  child: Image(
                    image: ResizeImage(
                      MemoryImage(image.bytes),
                      width: 228,
                      height: 174,
                      policy: ResizeImagePolicy.fit,
                    ),
                    fit: BoxFit.cover,
                    errorBuilder: (_, _, _) => Center(
                      child: FlintIcon(
                        FlintGlyph.image,
                        size: 20,
                        color: p.muted,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _removeButton(FlintPalette p, VoidCallback remove) {
    final active = _hovered || _focused;
    return IgnorePointer(
      ignoring: !active,
      child: AnimatedOpacity(
        duration: FlintMotion.resolve(context, FlintMotion.fast),
        opacity: active ? 1 : 0,
        child: Semantics(
          button: true,
          label: '移除 ${widget.image.name}',
          child: GestureDetector(
            key: ValueKey('img-remove-${widget.image.id}'),
            behavior: HitTestBehavior.opaque,
            onTap: remove,
            child: Container(
              margin: const EdgeInsets.all(5),
              width: 20,
              height: 20,
              decoration: BoxDecoration(
                color: p.fg.withValues(alpha: .92),
                shape: BoxShape.circle,
                border: Border.all(color: p.bg.withValues(alpha: .4)),
              ),
              alignment: Alignment.center,
              child: FlintIcon(FlintGlyph.close, size: 12, color: p.bg),
            ),
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final remove = widget.onRemove;
    return TextFieldTapRegion(
      child: FocusableActionDetector(
        mouseCursor: SystemMouseCursors.click,
        onShowHoverHighlight: (value) => setState(() => _hovered = value),
        onShowFocusHighlight: (value) => setState(() => _focused = value),
        shortcuts: {
          if (remove != null)
            const SingleActivator(LogicalKeyboardKey.delete):
                const DeleteCharacterIntent(forward: true),
        },
        actions: {
          ActivateIntent: CallbackAction<ActivateIntent>(
            onInvoke: (_) => widget.onPreview(),
          ),
          if (remove != null)
            DeleteCharacterIntent: CallbackAction<DeleteCharacterIntent>(
              onInvoke: (_) => remove(),
            ),
        },
        child: SizedBox(
          width: 76,
          height: 58,
          child: Stack(
            children: [
              Positioned.fill(child: _thumbnail(p)),
              if (remove != null)
                Positioned(top: 0, right: 0, child: _removeButton(p, remove)),
            ],
          ),
        ),
      ),
    );
  }
}

Future<void> showImageLightbox(
  BuildContext context,
  List<PendingImage> images,
  int index,
) {
  final dark = Theme.of(context).brightness == Brightness.dark;
  return showDialog<void>(
    context: context,
    requestFocus: true,
    barrierLabel: '关闭图片预览',
    barrierColor: const Color(0xff090a10).withValues(alpha: dark ? .55 : .34),
    animationStyle: AnimationStyle.noAnimation,
    builder: (_) => _ImageLightbox(images: images, initialIndex: index),
  );
}

class _ImageLightbox extends StatefulWidget {
  const _ImageLightbox({required this.images, required this.initialIndex});
  final List<PendingImage> images;
  final int initialIndex;

  @override
  State<_ImageLightbox> createState() => _ImageLightboxState();
}

class _ImageLightboxState extends State<_ImageLightbox> {
  final _transform = TransformationController();
  late int _index = widget.initialIndex;
  final _viewport = GlobalKey();
  static const _maxZoom = 8.0;

  @override
  void dispose() {
    _transform.dispose();
    super.dispose();
  }

  void _step(int delta) {
    if (widget.images.length < 2) return;
    _reset();
    setState(() => _index = (_index + delta) % widget.images.length);
  }

  void _reset() => _transform.value = Matrix4.identity();

  // Keep the point under the viewport centre fixed, even after a drag.
  void _zoom(double factor) {
    final size = _viewport.currentContext?.size;
    if (size == null) return;
    final scale = (_transform.value.getMaxScaleOnAxis() * factor).clamp(
      1.0,
      _maxZoom,
    );
    final center = size.center(Offset.zero);
    final offset = center - _transform.toScene(center) * scale;
    _transform.value = Matrix4.identity()
      ..translateByDouble(
        offset.dx.clamp(size.width * (1 - scale), 0.0),
        offset.dy.clamp(size.height * (1 - scale), 0.0),
        0,
        1,
      )
      ..scaleByDouble(scale, scale, 1, 1);
  }

  KeyEventResult _handleKey(FocusNode node, KeyEvent event) {
    if (event is KeyUpEvent || event.synthesized) return KeyEventResult.ignored;
    final keyboard = HardwareKeyboard.instance;
    if (keyboard.isAltPressed ||
        keyboard.isMetaPressed ||
        keyboard.isControlPressed) {
      return KeyEventResult.ignored;
    }
    switch (event.logicalKey) {
      case LogicalKeyboardKey.escape:
        if (event is KeyDownEvent) Navigator.of(context).pop();
      case LogicalKeyboardKey.arrowLeft:
        _step(-1);
      case LogicalKeyboardKey.arrowRight:
        _step(1);
      case LogicalKeyboardKey.add:
      case LogicalKeyboardKey.equal:
      case LogicalKeyboardKey.numpadAdd:
        _zoom(1.25);
      case LogicalKeyboardKey.minus:
      case LogicalKeyboardKey.numpadSubtract:
        _zoom(.8);
      case LogicalKeyboardKey.digit0:
      case LogicalKeyboardKey.numpad0:
        _reset();
      default:
        return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final image = widget.images[_index];
    return Focus(
      autofocus: true,
      onKeyEvent: _handleKey,
      child: Dialog(
        key: const ValueKey('image-preview-dialog'),
        elevation: 0,
        backgroundColor: p.popover,
        insetPadding: const EdgeInsets.all(24),
        shape: p.popoverShape(14),
        clipBehavior: Clip.antiAlias,
        child: LayoutBuilder(
          builder: (context, constraints) => FutureBuilder<Size?>(
            future: image.size,
            builder: (context, snapshot) {
              final natural = snapshot.data;
              final bounds = constraints
                  .loosen()
                  .enforce(const BoxConstraints(maxWidth: 1080, maxHeight: 900))
                  .biggest;
              final fitted = applyBoxFit(
                BoxFit.scaleDown,
                natural ?? const Size(560, 320),
                Size(bounds.width, bounds.height - 50),
              ).destination;
              final size = constraints.constrain(
                Size(
                  fitted.width.clamp(340.0, 1080.0),
                  fitted.height.clamp(180.0, 850.0) + 50,
                ),
              );
              return SizedBox.fromSize(
                size: size,
                child: Column(
                  children: [
                    _toolbar(p, image, natural, size.width),
                    Expanded(
                      child: ColoredBox(
                        key: _viewport,
                        color: p.sidebar,
                        child: InteractiveViewer(
                          key: ValueKey(image.id),
                          transformationController: _transform,
                          maxScale: _maxZoom,
                          child: SizedBox.expand(
                            child: Image.memory(
                              image.bytes,
                              fit: BoxFit.scaleDown,
                              semanticLabel: image.name,
                              errorBuilder: (_, _, _) => Center(
                                child: Text(
                                  '无法预览这张图片',
                                  style: FlintText.body.copyWith(
                                    color: p.muted,
                                  ),
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              );
            },
          ),
        ),
      ),
    );
  }

  Widget _toolbar(
    FlintPalette p,
    PendingImage image,
    Size? natural,
    double width,
  ) {
    final multiple = widget.images.length > 1;
    return Container(
      height: 50,
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: p.divider)),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 10),
        child: Row(
          children: [
            if (width >= 470) ...[
              const SizedBox(width: 6),
              FlintIcon(FlintGlyph.image, size: 16, color: p.muted),
              const SizedBox(width: 8),
            ],
            Expanded(
              child: Row(
                children: [
                  Flexible(
                    child: Text(
                      image.name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(
                        size: 13,
                        weight: FontWeight.w500,
                        color: p.fg,
                      ),
                    ),
                  ),
                  if (width >= 680) ...[
                    const SizedBox(width: 12),
                    Text(
                      image.details(natural),
                      style: FlintText.style(size: 12, color: p.muted),
                    ),
                  ],
                ],
              ),
            ),
            if (multiple) ...[
              RotatedBox(
                quarterTurns: 2,
                child: FlintButton(
                  size: FlintButtonSize.toolbar,
                  icon: FlintGlyph.chevronRight,
                  tooltip: '上一张 (←)',
                  onPressed: () => _step(-1),
                ),
              ),
              Text(
                '${_index + 1} / ${widget.images.length}',
                style: FlintText.style(size: 12, color: p.fg, monospace: true),
              ),
              FlintButton(
                size: FlintButtonSize.toolbar,
                icon: FlintGlyph.chevronRight,
                tooltip: '下一张 (→)',
                onPressed: () => _step(1),
              ),
              const SizedBox(width: 6),
            ],
            if (width >= 390 || !multiple)
              FlintButton(
                size: FlintButtonSize.toolbar,
                label: '−',
                tooltip: '缩小 (−)',
                onPressed: () => _zoom(.8),
              ),
            ValueListenableBuilder<Matrix4>(
              valueListenable: _transform,
              builder: (_, value, _) => SizedBox(
                width: 60,
                child: FlintButton(
                  size: FlintButtonSize.toolbar,
                  label: '${(value.getMaxScaleOnAxis() * 100).round()}%',
                  tooltip: '恢复适应窗口 (0)',
                  onPressed: _reset,
                ),
              ),
            ),
            if (width >= 390 || !multiple)
              FlintButton(
                size: FlintButtonSize.toolbar,
                icon: FlintGlyph.plus,
                tooltip: '放大 (+)',
                onPressed: () => _zoom(1.25),
              ),
            const SizedBox(width: 8),
            FlintButton(
              size: FlintButtonSize.toolbar,
              icon: FlintGlyph.close,
              tooltip: '关闭预览 (Esc)',
              circular: true,
              onPressed: () => Navigator.of(context).pop(),
            ),
          ],
        ),
      ),
    );
  }
}
