import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'app_localizations.dart';
import 'app_theme.dart';
import 'models.dart';

class HomeHeading extends StatelessWidget {
  const HomeHeading({
    super.key,
    required this.title,
    required this.subtitle,
  });

  final String title;
  final String subtitle;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(bottom: 22),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Text(title,
              style: const TextStyle(
                  fontSize: 27, height: 1.3, fontWeight: FontWeight.w700)),
          const SizedBox(height: 8),
          Text(subtitle,
              style: const TextStyle(color: CarryColors.muted, height: 1.5)),
        ]),
      );
}

class HomeFeedback extends StatelessWidget {
  const HomeFeedback({
    super.key,
    required this.busy,
    required this.progress,
    required this.message,
    required this.messageKey,
    required this.messageIsError,
  });

  final bool busy;
  final double? progress;
  final String message;
  final String? messageKey;
  final bool messageIsError;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (busy)
          Padding(
            padding: const EdgeInsets.only(bottom: 16),
            child:
                Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              LinearProgressIndicator(
                  value: progress,
                  borderRadius: BorderRadius.circular(8),
                  minHeight: 5),
              const SizedBox(height: 8),
              Text(
                  progress != null
                      ? l10n.format(
                          'uploading', {'percent': (progress! * 100).round()})
                      : l10n.text('processing'),
                  style:
                      const TextStyle(fontSize: 12, color: CarryColors.muted)),
            ]),
          ),
        if (message.isNotEmpty || messageKey != null)
          Padding(
            padding: const EdgeInsets.only(bottom: 16),
            child: CarryNotice(
                text: messageKey == null ? message : l10n.text(messageKey!),
                isError: messageIsError,
                icon: messageIsError
                    ? Icons.error_outline
                    : Icons.check_circle_outline),
          ),
      ],
    );
  }
}

class TransferTab extends StatelessWidget {
  const TransferTab({
    super.key,
    required this.connected,
    required this.canUpload,
    required this.busy,
    required this.progress,
    required this.message,
    required this.messageKey,
    required this.messageIsError,
    required this.hostName,
    required this.connectionLabel,
    required this.textController,
    required this.entries,
    required this.filter,
    required this.onOpenDevices,
    required this.onDraftChanged,
    required this.onChooseFile,
    required this.onSend,
    required this.onReload,
    required this.onFilterChanged,
    required this.onNoteKey,
  });

  final bool connected;
  final bool canUpload;
  final bool busy;
  final double? progress;
  final String message;
  final String? messageKey;
  final bool messageIsError;
  final String? hostName;
  final String connectionLabel;
  final TextEditingController textController;
  final List<Entry> entries;
  final String filter;
  final VoidCallback onOpenDevices;
  final VoidCallback onDraftChanged;
  final VoidCallback onChooseFile;
  final VoidCallback onSend;
  final VoidCallback onReload;
  final ValueChanged<String> onFilterChanged;
  final void Function(String key, {bool isError}) onNoteKey;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final visible =
        entries.where((entry) => filter == 'all' || entry.kind == filter);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        HomeHeading(
          title: l10n.text('heading'),
          subtitle: l10n.text('headingSubtitle'),
        ),
        Material(
          color: CarryColors.forest,
          borderRadius: BorderRadius.circular(20),
          clipBehavior: Clip.antiAlias,
          child: InkWell(
            onTap: onOpenDevices,
            child: Padding(
              padding: const EdgeInsets.all(20),
              child: Row(children: [
                const Icon(Icons.desktop_windows_outlined,
                    size: 40, color: Colors.white),
                const SizedBox(width: 18),
                Expanded(
                  child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(l10n.text('currentConnection'),
                            style: const TextStyle(
                                color: Color(0xFFCADFD6), fontSize: 12)),
                        const SizedBox(height: 6),
                        Text(
                            connected
                                ? hostName!
                                : l10n.text('connectComputer'),
                            style: const TextStyle(
                                color: Colors.white,
                                fontSize: 18,
                                fontWeight: FontWeight.w600)),
                        const SizedBox(height: 8),
                        Row(children: [
                          Icon(Icons.circle,
                              size: 7,
                              color: connected
                                  ? const Color(0xFF9AE4B2)
                                  : const Color(0xFFCADFD6)),
                          const SizedBox(width: 6),
                          Flexible(
                              child: Text(
                                  connected
                                      ? connectionLabel
                                      : l10n.text('notConnected'),
                                  style: const TextStyle(
                                      color: Color(0xFFCADFD6), fontSize: 12))),
                        ]),
                      ]),
                ),
                const SizedBox(width: 8),
                const Icon(Icons.chevron_right, color: Colors.white),
              ]),
            ),
          ),
        ),
        const SizedBox(height: 18),
        HomeFeedback(
          busy: busy,
          progress: progress,
          message: message,
          messageKey: messageKey,
          messageIsError: messageIsError,
        ),
        CarryCard(
          child:
              Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(l10n.text('sendContent'),
                style:
                    const TextStyle(fontSize: 17, fontWeight: FontWeight.w700)),
            const SizedBox(height: 14),
            TextField(
              key: const ValueKey('compose'),
              controller: textController,
              enabled: connected && !busy,
              minLines: 3,
              maxLines: 6,
              maxLength: 65536,
              onChanged: (_) => onDraftChanged(),
              decoration: InputDecoration(
                hintText: connected
                    ? l10n.text('composeConnected')
                    : l10n.text('composeDisconnected'),
                counterText: '',
              ),
            ),
            const SizedBox(height: 14),
            LayoutBuilder(builder: (context, constraints) {
              final buttons = [
                OutlinedButton.icon(
                    onPressed:
                        connected && !busy && canUpload ? onChooseFile : null,
                    icon: const Icon(Icons.attach_file_rounded, size: 19),
                    label: Text(l10n.text('chooseFile'))),
                FilledButton.icon(
                    onPressed: connected &&
                            !busy &&
                            textController.text.trim().isNotEmpty
                        ? onSend
                        : null,
                    icon: const Icon(Icons.send_outlined, size: 18),
                    label: Text(l10n.text('sendText'))),
              ];
              if (constraints.maxWidth < 300 ||
                  MediaQuery.textScalerOf(context).scale(14) > 19) {
                return Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      buttons[0],
                      const SizedBox(height: 10),
                      buttons[1],
                    ]);
              }
              return Row(children: [
                Expanded(child: buttons[0]),
                const SizedBox(width: 10),
                Expanded(child: buttons[1]),
              ]);
            }),
            if (connected && !canUpload)
              Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: Text(l10n.text('uploadUnavailable'),
                      style: const TextStyle(
                          color: CarryColors.muted, fontSize: 12))),
          ]),
        ),
        const SizedBox(height: 26),
        Row(children: [
          Expanded(
              child: Text(l10n.text('sharedHistory'),
                  style: const TextStyle(
                      fontSize: 20, fontWeight: FontWeight.w700))),
          IconButton(
              onPressed: connected && !busy ? onReload : null,
              tooltip: l10n.text('refreshHistory'),
              icon: const Icon(Icons.refresh_rounded)),
        ]),
        Text(l10n.text('clipboardManual'),
            style: const TextStyle(fontSize: 12, color: CarryColors.muted)),
        const SizedBox(height: 12),
        Wrap(spacing: 8, runSpacing: 8, children: [
          for (final item in {
            'all': l10n.text('all'),
            'text': l10n.text('text'),
            'image': l10n.text('image'),
            'files': l10n.text('files')
          }.entries)
            ChoiceChip(
                label: Text(item.value),
                selected: filter == item.key,
                showCheckmark: false,
                onSelected: (_) => onFilterChanged(item.key)),
        ]),
        const SizedBox(height: 14),
        if (visible.isEmpty)
          CarryCard(
            child: Column(children: [
              const SizedBox(height: 10),
              const Icon(Icons.inbox_outlined,
                  size: 40, color: CarryColors.muted),
              const SizedBox(height: 12),
              Text(
                  !connected
                      ? l10n.text('sharedContent')
                      : entries.isEmpty
                          ? l10n.text('noSharedContent')
                          : l10n.text('noItemsOfType'),
                  style: const TextStyle(fontWeight: FontWeight.w600)),
              const SizedBox(height: 6),
              Text(
                  !connected
                      ? l10n.text('connectThenHistory')
                      : l10n.text('captureThenRefresh'),
                  textAlign: TextAlign.center,
                  style: const TextStyle(
                      color: CarryColors.muted, fontSize: 12, height: 1.5)),
              const SizedBox(height: 10),
            ]),
          ),
        for (final entry in visible)
          HistoryCard(entry: entry, onNoteKey: onNoteKey),
      ],
    );
  }
}

class HistoryCard extends StatelessWidget {
  const HistoryCard({
    super.key,
    required this.entry,
    required this.onNoteKey,
  });

  final Entry entry;
  final void Function(String key, {bool isError}) onNoteKey;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final kind = switch (entry.kind) {
      'text' => l10n.text('text'),
      'image' => l10n.text('image'),
      'files' => l10n.text('files'),
      _ => l10n.text('text'),
    };
    final icon = switch (entry.kind) {
      'text' => Icons.notes_rounded,
      'image' => Icons.image_outlined,
      _ => Icons.insert_drive_file_outlined,
    };
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: CarryCard(
        padding: const EdgeInsets.all(16),
        child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Container(
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(
                  color: CarryColors.mint,
                  borderRadius: BorderRadius.circular(12)),
              child: Icon(icon, color: CarryColors.forest, size: 22)),
          const SizedBox(width: 12),
          Expanded(
              child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                Text(
                    entry.display.isEmpty
                        ? '$kind ${l10n.text('sharedContent')}'
                        : entry.display,
                    maxLines: 3,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontSize: 14, height: 1.5)),
                const SizedBox(height: 5),
                Text(
                    entry.isText ? kind : '$kind · ${l10n.text('previewOnly')}',
                    style: const TextStyle(
                        color: CarryColors.muted, fontSize: 12)),
              ])),
          if (entry.isText)
            IconButton(
              icon: const Icon(Icons.copy_outlined, size: 20),
              tooltip: l10n.text('copyClipboard'),
              onPressed: () async {
                try {
                  await Clipboard.setData(ClipboardData(text: entry.text!));
                  onNoteKey('copySuccess');
                } catch (_) {
                  onNoteKey('copyFailed', isError: true);
                }
              },
            ),
        ]),
      ),
    );
  }
}

class DeviceTab extends StatelessWidget {
  const DeviceTab({
    super.key,
    required this.busy,
    required this.progress,
    required this.message,
    required this.messageKey,
    required this.messageIsError,
    required this.paired,
    required this.hostName,
    required this.connectionLabel,
    required this.onScanComputer,
    required this.onPastePairing,
    required this.onDisconnect,
    required this.onOpenLoginAssist,
  });

  final bool busy;
  final double? progress;
  final String message;
  final String? messageKey;
  final bool messageIsError;
  final bool paired;
  final String? hostName;
  final String connectionLabel;
  final VoidCallback onScanComputer;
  final VoidCallback onPastePairing;
  final VoidCallback onDisconnect;
  final VoidCallback onOpenLoginAssist;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        HomeHeading(
          title: l10n.text('connectHeading'),
          subtitle: l10n.text('connectSubtitle'),
        ),
        const Padding(
          padding: EdgeInsets.only(bottom: 24),
          child: _DeviceIllustration(),
        ),
        HomeFeedback(
          busy: busy,
          progress: progress,
          message: message,
          messageKey: messageKey,
          messageIsError: messageIsError,
        ),
        CarryCard(
            child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
              Text(l10n.text('addComputer'),
                  style: const TextStyle(
                      fontSize: 20, fontWeight: FontWeight.w700)),
              const SizedBox(height: 10),
              Text(l10n.text('pairingHelp'),
                  style:
                      const TextStyle(color: CarryColors.muted, height: 1.6)),
              const SizedBox(height: 20),
              FilledButton.icon(
                  onPressed: busy ? null : onScanComputer,
                  icon: const Icon(Icons.qr_code_scanner_rounded),
                  label: Text(l10n.text('scanConnect'))),
              TextButton(
                  onPressed: busy ? null : onPastePairing,
                  child: Text(l10n.text('manualPairing'))),
              if (paired) ...[
                const Divider(height: 28),
                Text(hostName!,
                    style: const TextStyle(fontWeight: FontWeight.w600)),
                const SizedBox(height: 6),
                Text(connectionLabel,
                    style: const TextStyle(color: CarryColors.forest)),
                TextButton(
                    onPressed: busy ? null : onDisconnect,
                    child: Text(l10n.text('disconnect'))),
              ],
            ])),
        const SizedBox(height: 16),
        CarryNotice(text: l10n.text('sessionPrivacyNotice')),
        const SizedBox(height: 18),
        CarryCard(
          padding: EdgeInsets.zero,
          child: Material(
            type: MaterialType.transparency,
            borderRadius: BorderRadius.circular(CarryRadii.card),
            clipBehavior: Clip.antiAlias,
            child: ListTile(
              contentPadding:
                  const EdgeInsets.symmetric(horizontal: 20, vertical: 10),
              leading: const Icon(Icons.qr_code_scanner_rounded,
                  color: CarryColors.forest, size: 28),
              title: Text(l10n.text('loginAssist'),
                  style: const TextStyle(fontWeight: FontWeight.w600)),
              subtitle: Padding(
                  padding: const EdgeInsets.only(top: 4),
                  child: Text(l10n.text('inDevelopmentSynthetic'),
                      style: const TextStyle(
                          fontSize: 12, color: CarryColors.muted))),
              trailing: const Icon(Icons.chevron_right),
              onTap: onOpenLoginAssist,
            ),
          ),
        ),
      ],
    );
  }
}

class _DeviceIllustration extends StatelessWidget {
  const _DeviceIllustration();
  @override
  Widget build(BuildContext context) => Center(
        child: Container(
          width: 240,
          padding: const EdgeInsets.symmetric(vertical: 22),
          decoration: BoxDecoration(
              color: CarryColors.mint, borderRadius: BorderRadius.circular(60)),
          child:
              const Row(mainAxisAlignment: MainAxisAlignment.center, children: [
            Icon(Icons.smartphone_rounded, size: 49, color: CarryColors.forest),
            Padding(
                padding: EdgeInsets.symmetric(horizontal: 12),
                child: Icon(Icons.more_horiz_rounded,
                    size: 28, color: CarryColors.forest)),
            Icon(Icons.laptop_mac_rounded, size: 64, color: CarryColors.forest),
          ]),
        ),
      );
}
