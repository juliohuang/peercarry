import 'package:flutter/material.dart';

import 'app_localizations.dart';
import 'app_theme.dart';
import 'vault_models.dart';

class VaultHeader extends StatelessWidget {
  const VaultHeader({super.key});

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(l10n.text('vaultPrivacyTitle'),
            style: const TextStyle(fontSize: 24, fontWeight: FontWeight.w700)),
        const SizedBox(height: 6),
        Text(l10n.text('vaultPrivacy'),
            style: const TextStyle(color: CarryColors.muted, height: 1.4)),
      ],
    );
  }
}

class VaultEntryCard extends StatefulWidget {
  const VaultEntryCard({
    super.key,
    required this.entry,
    required this.onEdit,
    required this.onDelete,
  });

  final VaultEntry entry;
  final VoidCallback onEdit;
  final VoidCallback onDelete;

  @override
  State<VaultEntryCard> createState() => _VaultEntryCardState();
}

class _VaultEntryCardState extends State<VaultEntryCard> {
  bool _revealPassword = false;
  AppLocalizations get l10n => AppLocalizations.of(context);

  @override
  void didUpdateWidget(covariant VaultEntryCard oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.entry.id != widget.entry.id ||
        oldWidget.entry.password != widget.entry.password) {
      _revealPassword = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final entry = widget.entry;
    return CarryCard(
      padding: const EdgeInsets.all(16),
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          const Icon(Icons.key_rounded, color: CarryColors.forest),
          const SizedBox(width: 10),
          Expanded(
            child:
                Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(entry.name,
                  style: const TextStyle(
                      fontWeight: FontWeight.w700, fontSize: 16)),
              const SizedBox(height: 3),
              Text(
                  '${vaultCategoryLabel(entry.category, l10n)} · ${entry.environment}',
                  style:
                      const TextStyle(color: CarryColors.muted, fontSize: 12)),
            ]),
          ),
          IconButton(
            tooltip: l10n.text('editEntry'),
            onPressed: widget.onEdit,
            icon: const Icon(Icons.edit_outlined),
          ),
          IconButton(
            tooltip: l10n.text('deleteEntry'),
            onPressed: widget.onDelete,
            icon: const Icon(Icons.delete_outline),
          ),
        ]),
        const SizedBox(height: 10),
        _detail(
            l10n.text('address'),
            entry.port == null
                ? entry.address
                : '${entry.address}:${entry.port}'),
        if (entry.username.isNotEmpty)
          _detail(l10n.text('username'), entry.username),
        Row(children: [
          Expanded(
              child: _detail(l10n.text('password'),
                  _revealPassword ? entry.password : '••••••••')),
          IconButton(
            tooltip: _revealPassword
                ? l10n.text('hidePassword')
                : l10n.text('showPassword'),
            onPressed: () => setState(() => _revealPassword = !_revealPassword),
            icon:
                Icon(_revealPassword ? Icons.visibility_off : Icons.visibility),
          ),
        ]),
        if (entry.databaseName?.isNotEmpty == true)
          _detail(l10n.text('database'), entry.databaseName!),
        if (entry.tls)
          _detail(l10n.text('tlsEnabled'), l10n.text('tlsEnabledValue')),
        if (entry.usage.isNotEmpty)
          _detail(l10n.text('usageOptional'), entry.usage),
        if (entry.tags.isNotEmpty)
          _detail(l10n.text('tagsOptional'), entry.tags.join(' · ')),
        if (entry.expiresAt != null)
          _detail(
              l10n.text('expiresReminder'),
              MaterialLocalizations.of(context)
                  .formatShortDate(entry.expiresAt!)),
      ]),
    );
  }

  Widget _detail(String label, String value) => Padding(
        padding: const EdgeInsets.symmetric(vertical: 4),
        child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          SizedBox(
            width: 72,
            child:
                Text(label, style: const TextStyle(color: CarryColors.muted)),
          ),
          Expanded(child: Text(value)),
        ]),
      );
}

class VaultEntryDialog extends StatefulWidget {
  const VaultEntryDialog({super.key, this.entry});
  final VaultEntry? entry;

  @override
  State<VaultEntryDialog> createState() => _VaultEntryDialogState();
}

class _VaultEntryDialogState extends State<VaultEntryDialog>
    with WidgetsBindingObserver {
  AppLocalizations get l10n => AppLocalizations.of(context);
  final _formKey = GlobalKey<FormState>();
  late final TextEditingController _name;
  late final TextEditingController _environment;
  late final TextEditingController _address;
  late final TextEditingController _port;
  late final TextEditingController _username;
  late final TextEditingController _password;
  late final TextEditingController _database;
  late final TextEditingController _usage;
  late final TextEditingController _tags;
  late VaultCategory _category;
  bool _tls = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    final entry = widget.entry;
    _name = TextEditingController(text: entry?.name ?? '');
    _environment = TextEditingController(text: entry?.environment ?? '');
    _address = TextEditingController(text: entry?.address ?? '');
    _port = TextEditingController(
        text: entry?.port == null ? '' : '${entry!.port}');
    _username = TextEditingController(text: entry?.username ?? '');
    _password = TextEditingController(text: entry?.password ?? '');
    _database = TextEditingController(text: entry?.databaseName ?? '');
    _usage = TextEditingController(text: entry?.usage ?? '');
    _tags = TextEditingController(text: entry?.tags.join(', ') ?? '');
    _category = entry?.category ?? VaultCategory.website;
    _tls = entry?.tls ?? false;
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    for (final controller in [
      _name,
      _environment,
      _address,
      _port,
      _username,
      _password,
      _database,
      _usage,
      _tags,
    ]) {
      controller.clear();
      controller.dispose();
    }
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state != AppLifecycleState.resumed && mounted) {
      _password.clear();
    }
  }

  TextFormField _field(String label, TextEditingController controller,
          {bool secret = false,
          bool required = false,
          TextInputType? keyboardType}) =>
      TextFormField(
        controller: controller,
        obscureText: secret,
        enableSuggestions: false,
        autocorrect: false,
        keyboardType: keyboardType,
        decoration: InputDecoration(labelText: label),
        validator: (value) {
          if (required && (value == null || value.trim().isEmpty)) {
            return l10n.format('requiredField', {'name': label});
          }
          if (controller == _port && value != null && value.trim().isNotEmpty) {
            final port = int.tryParse(value.trim());
            if (port == null || port < 1 || port > 65535) {
              return l10n.text('invalidPort');
            }
          }
          return null;
        },
      );

  void _save() {
    if (!_formKey.currentState!.validate()) return;
    final now = DateTime.now();
    final entry = VaultEntry(
      id: widget.entry?.id ?? '',
      name: _name.text.trim(),
      category: _category,
      environment: _environment.text.trim(),
      address: _address.text.trim(),
      port: int.tryParse(_port.text.trim()),
      username: _username.text.trim(),
      password: _password.text,
      databaseName:
          _database.text.trim().isEmpty ? null : _database.text.trim(),
      tls: _tls,
      usage: _usage.text.trim(),
      tags: _tags.text
          .split(',')
          .map((tag) => tag.trim())
          .where((tag) => tag.isNotEmpty)
          .toList(),
      expiresAt: widget.entry?.expiresAt,
      updatedAt: now,
    );
    Navigator.pop(context, entry);
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
        title: Text(widget.entry == null
            ? l10n.text('newEntry')
            : l10n.text('editAccountEntry')),
        content: SizedBox(
          width: 480,
          child: SingleChildScrollView(
            child: Form(
              key: _formKey,
              child: Column(mainAxisSize: MainAxisSize.min, children: [
                DropdownButtonFormField<VaultCategory>(
                  initialValue: _category,
                  decoration: InputDecoration(labelText: l10n.text('category')),
                  items: [
                    for (final category in VaultCategory.values)
                      DropdownMenuItem(
                          value: category,
                          child: Text(vaultCategoryLabel(category, l10n))),
                  ],
                  onChanged: (value) =>
                      setState(() => _category = value ?? _category),
                ),
                _field(l10n.text('name'), _name, required: true),
                _field(l10n.text('environment'), _environment),
                _field(l10n.text('address'), _address, required: true),
                _field(l10n.text('portOptional'), _port,
                    keyboardType: TextInputType.number),
                _field(l10n.text('username'), _username),
                _field(l10n.text('password'), _password, secret: true),
                _field(l10n.text('databaseOptional'), _database),
                _field(l10n.text('usageOptional'), _usage),
                _field(l10n.text('tagsOptional'), _tags),
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  title: Text(l10n.text('enableTls')),
                  value: _tls,
                  onChanged: (value) => setState(() => _tls = value),
                ),
              ]),
            ),
          ),
        ),
        actions: [
          TextButton(
              onPressed: () => Navigator.pop(context),
              child: Text(l10n.text('cancel'))),
          FilledButton(onPressed: _save, child: Text(l10n.text('save'))),
        ],
      );
}
