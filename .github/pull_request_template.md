## Что изменено и зачем

<!-- Кратко: какая задача/баг, что меняется, как проверено. -->

## Дизайн и Penpot (обязательно для изменений внешнего вида)

- [ ] Изменение внешнего вида согласовано через Penpot (revision: __, CB: __).
- [ ] Если менялся сам дизайн: обновлены `design/penpot/radrust-vpn-0.8.0.penpot` / `design-system.json` / спецификации, выполнен `scripts/design/freeze_design.py --approve ...`, в `APPROVALS.md` и `manifest.json` совпадает SHA-256.
- [ ] Если менялись дизайн-зависимые UI-файлы: выполнен `python scripts/design/update_ui_lock.py --ref CB-xxx` и в `ui-lock.json` есть ссылка на одобренный CB.
- [ ] `python scripts/design/verify_design.py` проходит локально.
- [ ] Публичные/поведенческие изменения не затронуты без отдельного согласования; секреты в репозиторий не попали.

## Проверки

- [ ] `scripts\dev.cmd verify` (Windows) / `bash scripts/dev.sh verify` (Linux/WSL)
- [ ] При необходимости: `scripts\dev.cmd e2e`, обновлены скриншоты/документация.

## Риски и примечания

<!-- Необязательно: миграции, совместимость, известные ограничения. -->
