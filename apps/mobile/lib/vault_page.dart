import 'dart:async';

import 'package:flutter/material.dart';

import 'app_localizations.dart';
import 'app_theme.dart';
import 'vault_models.dart';
import 'vault_widgets.dart';

export 'vault_models.dart' show VaultCategory, VaultController, VaultEntry;

class VaultPage extends StatefulWidget {
  const VaultPage({super.key, this.controller});

  final VaultController? controller;

  @override
  State<VaultPage> createState() => _VaultPageState();
}

class _VaultPageState extends State<VaultPage> with WidgetsBindingObserver {
  final _masterPassword = TextEditingController();
  final _search = TextEditingController();
  List<VaultEntry> _entries = const [];
  VaultCategory? _category;
  bool _unlocked = false;
  bool _busy = false;
  bool _pendingUnlock = false;
  bool _locking = false;
  bool _foreground = true;
  bool _modalOpen = false;
  int _generation = 0;
  String? _notice;
  bool _isError = false;

  VaultController? get _controller => widget.controller;
  bool get _available => _controller?.isAvailable ?? false;
  AppLocalizations get l10n => AppLocalizations.of(context);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didUpdateWidget(covariant VaultPage oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      _generation++;
      _masterPassword.clear();
      if (_modalOpen) {
        _modalOpen = false;
        unawaited(Navigator.of(context).maybePop());
      }
      final wasUnlocked = _unlocked;
      setState(() {
        _unlocked = false;
        _busy = false;
        _entries = const [];
        _search.clear();
      });
      if (wasUnlocked && oldWidget.controller != null) {
        unawaited(oldWidget.controller!.lock().catchError((_) {}));
      }
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    _foreground = state == AppLifecycleState.resumed;
    if (state != AppLifecycleState.resumed) unawaited(_lock());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _masterPassword.clear();
    _search.clear();
    _masterPassword.dispose();
    _search.dispose();
    final controller = _controller;
    if (_unlocked && controller != null) {
      unawaited(controller.lock().catchError((_) {}));
    }
    super.dispose();
  }

  void _setNotice(String message, {bool error = false}) {
    if (!mounted) return;
    setState(() {
      _notice = message;
      _isError = error;
    });
  }

  Future<void> _unlock() async {
    final controller = _controller;
    if (!_available ||
        controller == null ||
        _busy ||
        _pendingUnlock ||
        _locking ||
        !_foreground) {
      return;
    }
    final secret = _masterPassword.text;
    _masterPassword.clear();
    if (secret.isEmpty) {
      _setNotice(l10n.text('enterMaster'), error: true);
      return;
    }
    final generation = ++_generation;
    _pendingUnlock = true;
    setState(() {
      _busy = true;
      _notice = null;
    });
    try {
      await controller.unlock(secret);
      if (!mounted || generation != _generation) {
        await controller.lock();
        return;
      }
      if (!mounted) return;
      setState(() {
        _unlocked = true;
        _busy = false;
      });
      _setNotice(l10n.text('vaultUnlocked'));
      await _refresh();
    } catch (_) {
      if (mounted && generation == _generation) {
        setState(() => _busy = false);
        _setNotice(l10n.text('unlockFailed'), error: true);
      }
    } finally {
      _pendingUnlock = false;
      if (mounted && identical(controller, _controller)) {
        setState(() => _busy = _locking);
      }
    }
  }

  Future<void> _lock({bool showNotice = true}) async {
    if (_locking) return;
    final wasUnlocked = _unlocked;
    _locking = wasUnlocked;
    _generation++;
    _masterPassword.clear();
    if (_modalOpen && mounted) {
      _modalOpen = false;
      unawaited(Navigator.of(context).maybePop());
    }
    setStateIfMounted(() {
      _unlocked = false;
      _busy = _locking || _pendingUnlock;
      _entries = const [];
      _search.clear();
    });
    final controller = _controller;
    if (wasUnlocked && controller != null) {
      try {
        await controller.lock();
      } catch (_) {
        if (showNotice) _setNotice(l10n.text('lockFailed'), error: true);
        return;
      } finally {
        _locking = false;
        if (mounted) setState(() => _busy = _pendingUnlock);
      }
    }
    if (showNotice && wasUnlocked) _setNotice(l10n.text('vaultLocked'));
  }

  // Avoid setState after disposal in lifecycle and widget replacement paths.
  void setStateIfMounted(VoidCallback callback) {
    if (mounted) setState(callback);
  }

  Future<void> _refresh() async {
    final controller = _controller;
    if (!_unlocked || controller == null) return;
    final generation = ++_generation;
    try {
      final entries = await controller.list(query: _search.text.trim());
      if (mounted && _unlocked && generation == _generation) {
        setState(() => _entries = entries);
      }
    } catch (_) {
      if (mounted && _unlocked && generation == _generation) {
        _setNotice(l10n.text('readFailed'), error: true);
      }
    }
  }

  Future<void> _edit([VaultEntry? existing]) async {
    final controller = _controller;
    final generation = _generation;
    if (controller == null || !_unlocked) return;
    _modalOpen = true;
    final entry = await showDialog<VaultEntry>(
      context: context,
      builder: (_) => VaultEntryDialog(entry: existing),
    );
    _modalOpen = false;
    if (entry == null || !mounted) return;
    if (!_unlocked ||
        generation != _generation ||
        !identical(controller, _controller)) {
      return;
    }
    try {
      if (existing == null) {
        await controller.create(entry);
      } else {
        await controller.update(entry);
      }
      await _refresh();
      if (mounted && _unlocked && identical(controller, _controller)) {
        _setNotice(existing == null
            ? l10n.text('entryAdded')
            : l10n.text('entrySaved'));
      }
    } catch (_) {
      _setNotice(l10n.text('saveFailed'), error: true);
    }
  }

  Future<void> _delete(VaultEntry entry) async {
    final controller = _controller;
    if (controller == null || !_unlocked) return;
    final generation = _generation;
    _modalOpen = true;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(l10n.text('deleteConfirm')),
        content: Text(l10n.format('deleteEntryBody', {'name': entry.name})),
        actions: [
          TextButton(
              onPressed: () => Navigator.pop(context, false),
              child: Text(l10n.text('cancel'))),
          FilledButton(
              onPressed: () => Navigator.pop(context, true),
              child: Text(l10n.text('delete'))),
        ],
      ),
    );
    _modalOpen = false;
    if (confirmed != true ||
        !mounted ||
        !_unlocked ||
        generation != _generation ||
        !identical(controller, _controller)) {
      return;
    }
    try {
      await controller.delete(entry.id);
      if (!mounted ||
          !_unlocked ||
          generation != _generation ||
          !identical(controller, _controller)) {
        return;
      }
      await _refresh();
      if (mounted) _setNotice(l10n.text('entryDeleted'));
    } catch (_) {
      _setNotice(l10n.text('deleteFailed'), error: true);
    }
  }

  List<VaultEntry> get _visibleEntries => _entries
      .where((entry) => _category == null || entry.category == _category)
      .toList(growable: false);

  @override
  Widget build(BuildContext context) => Scaffold(
        appBar: AppBar(
          title: Text(l10n.text('vaultTitle')),
          actions: [
            if (_unlocked)
              IconButton(
                tooltip: l10n.text('vaultLock'),
                onPressed: _busy ? null : () => unawaited(_lock()),
                icon: const Icon(Icons.lock_outline),
              ),
          ],
        ),
        body: SafeArea(
          child: Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 680),
              child: ListView(
                padding: const EdgeInsets.fromLTRB(20, 12, 20, 32),
                children: [
                  const VaultHeader(),
                  const SizedBox(height: 16),
                  if (!_available) _unavailableCard(),
                  if (_available && !_unlocked) _unlockCard(),
                  if (_available && _unlocked) _listView(),
                  if (_notice != null) ...[
                    const SizedBox(height: 14),
                    CarryNotice(
                      text: _notice!,
                      isError: _isError,
                      icon: _isError
                          ? Icons.error_outline
                          : Icons.check_circle_outline,
                    ),
                  ],
                ],
              ),
            ),
          ),
        ),
      );

  Widget _unavailableCard() => CarryCard(
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          const Icon(Icons.lock_clock_outlined,
              color: CarryColors.forest, size: 30),
          const SizedBox(height: 14),
          Text(l10n.text('vaultNotConnected'),
              style:
                  const TextStyle(fontSize: 18, fontWeight: FontWeight.w700)),
          const SizedBox(height: 6),
          Text(l10n.text('vaultUnavailable'),
              style: const TextStyle(color: CarryColors.muted, height: 1.5)),
        ]),
      );

  Widget _unlockCard() => CarryCard(
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          const Icon(Icons.shield_outlined,
              color: CarryColors.forest, size: 30),
          const SizedBox(height: 14),
          Text(l10n.text('unlockVault'),
              style:
                  const TextStyle(fontSize: 18, fontWeight: FontWeight.w700)),
          const SizedBox(height: 6),
          Text(l10n.text('enterMasterPassword'),
              style: const TextStyle(color: CarryColors.muted)),
          const SizedBox(height: 18),
          TextField(
            controller: _masterPassword,
            obscureText: true,
            enableSuggestions: false,
            autocorrect: false,
            textInputAction: TextInputAction.done,
            onSubmitted: (_) => unawaited(_unlock()),
            decoration: InputDecoration(
              labelText: l10n.text('masterPassword'),
              prefixIcon: const Icon(Icons.key_outlined),
            ),
          ),
          const SizedBox(height: 14),
          SizedBox(
            width: double.infinity,
            child: FilledButton(
              onPressed: _busy ? null : () => unawaited(_unlock()),
              child: _busy
                  ? const SizedBox(
                      width: 20,
                      height: 20,
                      child: CircularProgressIndicator(strokeWidth: 2))
                  : Text(l10n.text('unlock')),
            ),
          ),
        ]),
      );

  Widget _listView() => Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(children: [
            Expanded(
              child: Text(l10n.text('accountEntries'),
                  style: const TextStyle(
                      fontSize: 20, fontWeight: FontWeight.w700)),
            ),
            FilledButton.icon(
              onPressed: _busy ? null : () => unawaited(_edit()),
              icon: const Icon(Icons.add, size: 18),
              label: Text(l10n.text('addNew')),
            ),
          ]),
          const SizedBox(height: 14),
          TextField(
            controller: _search,
            enableSuggestions: false,
            autocorrect: false,
            onChanged: (_) => unawaited(_refresh()),
            decoration: InputDecoration(
              hintText: l10n.text('searchVault'),
              prefixIcon: const Icon(Icons.search),
              suffixIcon: IconButton(
                tooltip: l10n.text('clearSearch'),
                onPressed: () {
                  _search.clear();
                  unawaited(_refresh());
                },
                icon: const Icon(Icons.close),
              ),
            ),
          ),
          const SizedBox(height: 10),
          Wrap(spacing: 8, runSpacing: 4, children: [
            _categoryChip(null, l10n.text('all')),
            for (final category in VaultCategory.values)
              _categoryChip(category, vaultCategoryLabel(category, l10n)),
          ]),
          const SizedBox(height: 12),
          if (_visibleEntries.isEmpty)
            CarryCard(
              child: Center(
                child: Text(l10n.text('noMatchingEntries'),
                    style: const TextStyle(color: CarryColors.muted)),
              ),
            )
          else
            for (final entry in _visibleEntries) ...[
              VaultEntryCard(
                key: ValueKey(entry.id),
                entry: entry,
                onEdit: () => unawaited(_edit(entry)),
                onDelete: () => unawaited(_delete(entry)),
              ),
              const SizedBox(height: 10),
            ],
        ],
      );

  Widget _categoryChip(VaultCategory? value, String label) => ChoiceChip(
        label: Text(label),
        selected: _category == value,
        onSelected: (_) => setState(() => _category = value),
      );
}
