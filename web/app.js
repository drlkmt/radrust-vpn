(() => {
  'use strict';

  const token = document.querySelector('meta[name="radrust-token"]')?.content || '';
  const $ = (id) => document.getElementById(id);
  const el = {
    netTitle: $('net-title'), sideState: $('side-state'), sideNetwork: $('side-network'),
    heroBadge: $('hero-badge'), myIp: $('my-ip'), copyIp: $('copy-ip'),
    copyInvite: $('copy-invite'), disconnect: $('disconnect'), disconnectLabel: $('disconnect-label'),
    errorBanner: $('error-banner'), errorText: $('error-text'),
    reconnectBanner: $('reconnect-banner'), reconnectText: $('reconnect-text'),
    peerCount: $('peer-count'), peerWord: $('peer-word'), peerFoot: $('peer-foot'),
    navPeerCount: $('nav-peer-count'), peersChip: $('peers-chip'), peersList: $('peers-list'),
    rxBytes: $('rx-bytes'), rxPackets: $('rx-packets'), txBytes: $('tx-bytes'), txPackets: $('tx-packets'),
    dropCount: $('drop-count'), tunMode: $('tun-mode'), tunFoot: $('tun-foot'),
    radarNodes: $('radar-nodes'), radarCaption: $('radar-caption'),
    toast: $('toast'),
  };

  const phaseLabel = {
    starting: 'Запуск…',
    connecting: 'Подключение…',
    connected: 'Защищённое соединение активно',
    reconnecting: 'Восстанавливаем соединение…',
    error: 'Ошибка подключения',
    disconnected: 'VPN отключён',
  };

  let last = null;
  let refreshing = false;
  let stopping = false;
  let toastTimer = 0;
  let lastPeerSig = '';
  let lastRadarSig = '';

  const plural = (n, forms) => {
    const n10 = n % 10;
    const n100 = n % 100;
    if (n10 === 1 && n100 !== 11) return forms[0];
    if (n10 >= 2 && n10 <= 4 && (n100 < 10 || n100 >= 20)) return forms[1];
    return forms[2];
  };

  function formatBytes(n) {
    if (!n) return '0 Б';
    const units = ['Б', 'КБ', 'МБ', 'ГБ', 'ТБ'];
    const i = Math.min(Math.floor(Math.log(n) / Math.log(1024)), units.length - 1);
    const value = n / Math.pow(1024, i);
    const digits = i === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
    return `${value.toLocaleString('ru-RU', { maximumFractionDigits: digits })} ${units[i]}`;
  }

  async function api(path, options = {}) {
    const headers = { 'X-RadRust-Token': token };
    if (options.body) headers['Content-Type'] = 'application/json';
    const response = await fetch(path, { ...options, headers, cache: 'no-store' });
    let payload = null;
    try { payload = await response.json(); } catch (_) { /* non-JSON error */ }
    if (!response.ok) {
      throw new Error(payload?.error || `HTTP ${response.status}`);
    }
    return payload;
  }

  function showToast(message, isError = false) {
    clearTimeout(toastTimer);
    el.toast.textContent = message;
    el.toast.classList.toggle('error', isError);
    el.toast.classList.add('show');
    toastTimer = window.setTimeout(() => el.toast.classList.remove('show'), 3300);
  }

  async function copyText(text, successMessage) {
    try {
      if (navigator.clipboard && window.isSecureContext) {
        await navigator.clipboard.writeText(text);
      } else {
        const area = document.createElement('textarea');
        area.value = text;
        area.setAttribute('readonly', '');
        area.style.position = 'fixed';
        area.style.left = '-9999px';
        document.body.appendChild(area);
        area.select();
        const ok = document.execCommand('copy');
        area.remove();
        if (!ok) throw new Error('clipboard unavailable');
      }
      showToast(successMessage);
    } catch (_) {
      showToast('Не удалось скопировать в буфер обмена. Выделите значение вручную.', true);
    }
  }

  function updateControls(state) {
    el.copyInvite.disabled = stopping;
    el.disconnect.disabled = stopping;
    el.disconnectLabel.textContent = state === 'error' ? 'Остановить' : 'Отключиться';
  }

  function setActiveNav(target) {
    document.querySelectorAll('.nav-item').forEach((item) => {
      item.classList.toggle('active', item.dataset.target === target);
    });
  }

  function renderPeers(s) {
    const sig = `${s.state}|${s.peers.map((p) => `${p.ip}:${p.name}`).join('|')}`;
    if (sig === lastPeerSig) return;
    lastPeerSig = sig;
    el.peersList.replaceChildren();

    if (!s.peers.length) {
      let title = 'Пока только вы';
      let text = 'Пригласите другое устройство — оно появится здесь сразу после подключения.';
      if (s.state === 'connecting' || s.state === 'starting' || s.state === 'reconnecting') {
        title = 'Подключаемся к сети';
        text = 'Как только защищённый туннель будет установлен, здесь появятся участники.';
      } else if (s.state === 'error' || s.state === 'disconnected') {
        title = 'Нет активного подключения';
        text = 'Запустите VPN, чтобы увидеть устройства вашей виртуальной сети.';
      }
      const empty = document.createElement('div');
      empty.className = 'empty-state';
      const art = document.createElement('div');
      art.className = 'empty-art';
      art.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M16 11a4 4 0 1 0-3.9-5 4 4 0 0 0 3.9 5ZM8 12a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7Zm8 1c-3 0-6 1.6-6 4.5V20h12v-2.5c0-2.9-3-4.5-6-4.5ZM8 14c-2.8 0-6 1.4-6 4.2V20h5v-2.5c0-1.1.4-2.1 1.1-2.9A10 10 0 0 0 8 14Z"/></svg>';
      const strong = document.createElement('strong');
      strong.textContent = title;
      const p = document.createElement('p');
      p.textContent = text;
      empty.append(art, strong, p);
      el.peersList.append(empty);
      return;
    }

    s.peers.forEach((peer, index) => {
      const card = document.createElement('div');
      card.className = 'peer-card';
      card.style.animationDelay = `${Math.min(index * 35, 280)}ms`;

      const avatar = document.createElement('div');
      const hostOctet = Number.parseInt(peer.ip.split('.').pop() || '0', 10) || 0;
      avatar.className = `avatar p${hostOctet % 6}`;
      const words = String(peer.name).trim().split(/\s+/).filter(Boolean);
      let initials = '??';
      if (words.length > 1) {
        initials = `${Array.from(words[0])[0] || ''}${Array.from(words[1])[0] || ''}`;
      } else if (words.length === 1) {
        initials = Array.from(words[0]).slice(0, 2).join('');
      }
      avatar.textContent = initials.toUpperCase();
      avatar.setAttribute('aria-hidden', 'true');

      const info = document.createElement('div');
      info.className = 'peer-info';
      const name = document.createElement('div');
      name.className = 'peer-name';
      name.textContent = peer.name;
      name.title = peer.name;
      const ip = document.createElement('div');
      ip.className = 'peer-ip';
      ip.textContent = peer.ip;
      info.append(name, ip);

      const presence = document.createElement('span');
      presence.className = 'peer-presence';
      presence.textContent = 'в сети';

      const copy = document.createElement('button');
      copy.type = 'button';
      copy.className = 'peer-copy';
      copy.title = 'Скопировать IP-адрес';
      copy.setAttribute('aria-label', `Скопировать IP-адрес ${peer.name}`);
      copy.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 2h9a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-2v-2h2V4H9v2H7V4a2 2 0 0 1 2-2Zm-3 6h9a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V10a2 2 0 0 1 2-2Zm0 2v10h9V10H6Z"/></svg>';
      copy.addEventListener('click', () => copyText(peer.ip, `IP-адрес ${peer.ip} скопирован`));

      card.append(avatar, info, presence, copy);
      el.peersList.append(card);
    });
  }

  function renderRadar(s) {
    const nodes = s.state === 'connected' ? s.peers.slice(0, 12) : [];
    const sig = `${s.state}|${nodes.map((p) => p.ip).join('|')}`;
    if (sig !== lastRadarSig) {
      lastRadarSig = sig;
      el.radarNodes.replaceChildren();
      const step = 360 / Math.max(nodes.length, 2);
      nodes.forEach((peer, i) => {
        const angle = (-90 + i * step) * Math.PI / 180;
        const radius = i % 2 === 0 ? 42 : 33;
        const node = document.createElement('span');
        node.className = `radar-node p${i % 6}`;
        node.style.left = `${50 + Math.cos(angle) * radius}%`;
        node.style.top = `${50 + Math.sin(angle) * radius}%`;
        node.style.animationDelay = `${i * 45}ms, ${i * 190}ms`;
        node.title = `${peer.name} · ${peer.ip}`;
        el.radarNodes.append(node);
      });
    }
    if (s.state === 'connected') {
      el.radarCaption.textContent = nodes.length
        ? `Защищённый периметр · ${nodes.length} ${plural(nodes.length, ['устройство', 'устройства', 'устройств'])}`
        : 'Сеть готова к подключениям';
    } else if (s.state === 'reconnecting' || s.state === 'connecting' || s.state === 'starting') {
      el.radarCaption.textContent = 'Устанавливаем защищённый канал';
    } else {
      el.radarCaption.textContent = 'Ожидание защищённого канала';
    }
  }

  function render(s) {
    last = s;
    const state = s.state || 'disconnected';
    document.body.dataset.state = state;
    document.title = `${s.networkName || 'RadRust VPN'} — RadRust VPN`;

    el.netTitle.textContent = s.networkName || 'RadRust VPN';
    el.sideState.textContent = phaseLabel[state] || state;
    el.sideNetwork.textContent = state === 'connected' ? (s.hubName || s.networkName || s.hubEndpoint) : s.hubEndpoint || '';
    el.heroBadge.textContent = phaseLabel[state] || state;

    el.myIp.textContent = s.assignedIp ? `${s.assignedIp}/${s.prefixLen ?? ''}` : '—';
    el.copyIp.disabled = !s.assignedIp;

    const count = s.peers.length;
    el.peerCount.textContent = String(count);
    el.peerWord.textContent = plural(count, ['устройство', 'устройства', 'устройств']);
    el.navPeerCount.textContent = String(count);
    el.peersChip.textContent = `${count} онлайн`;
    if (state === 'connected') {
      el.peerFoot.textContent = count
        ? `Вы и ещё ${count} ${plural(count, ['устройство', 'устройства', 'устройств'])} в одной сети`
        : 'Вы — первый участник этой сети';
    } else {
      el.peerFoot.textContent = `Хаб: ${s.hubEndpoint || '—'}`;
    }

    const counters = s.counters || {};
    el.rxBytes.textContent = formatBytes(counters.rxBytes || 0);
    el.txBytes.textContent = formatBytes(counters.txBytes || 0);
    el.rxPackets.textContent = `${counters.rxPackets || 0} ${plural(counters.rxPackets || 0, ['пакет', 'пакета', 'пакетов'])}`;
    el.txPackets.textContent = `${counters.txPackets || 0} ${plural(counters.txPackets || 0, ['пакет', 'пакета', 'пакетов'])}`;
    el.dropCount.textContent = String(counters.dropped || 0);

    if (state === 'connected') {
      if (s.tun?.ready) {
        el.tunMode.textContent = 'Wintun';
        el.tunFoot.textContent = `Адаптер ${s.tun.adapterName} · MTU ${s.mtu}`;
      } else {
        el.tunMode.textContent = s.tun?.requested ? 'Нет адаптера' : 'Без TUN';
        el.tunFoot.textContent = s.tun?.requested
          ? 'Виртуальный адаптер не активен'
          : 'Без IP-трафика: Wintun не активен';
      }
    } else {
      el.tunMode.textContent = '—';
      el.tunFoot.textContent = s.tun?.requested ? 'Ожидаем назначение адреса' : 'Запущено в режиме без TUN';
    }

    const hasError = state === 'error' || state === 'disconnected' && Boolean(s.lastError);
    el.errorBanner.hidden = !hasError;
    if (hasError) el.errorText.textContent = s.lastError || 'Неизвестная ошибка';
    const reconnecting = state === 'reconnecting';
    el.reconnectBanner.hidden = !reconnecting;
    if (reconnecting) {
      el.reconnectText.textContent = `${s.lastError ? `${s.lastError}. ` : ''}Попытка переподключения № ${(s.reconnects || 0) + 1} — приглашение и адрес сохранены.`;
    }

    renderRadar(s);
    renderPeers(s);
    updateControls(state);
  }

  function applyStopped() {
    stopping = true;
    const base = last ? { ...last, state: 'disconnected', assignedIp: null, connectedSinceMs: null, peers: [], lastError: null, tun: { ...(last.tun || {}), ready: false } } : null;
    if (base) {
      render(base);
      el.errorBanner.hidden = true;
      el.sideNetwork.textContent = 'Процесс VPN остановлен';
    }
  }

  async function refresh() {
    if (refreshing || stopping) return;
    refreshing = true;
    try {
      const snapshot = await api('/api/status');
      render(snapshot);
    } catch (err) {
      if (stopping) return;
      document.body.dataset.state = 'disconnected';
      el.sideState.textContent = 'Нет связи с VPN';
      el.heroBadge.textContent = 'VPN недоступен';
      el.errorBanner.hidden = false;
      el.errorText.textContent = 'Панель управления потеряла связь с процессом RadRust VPN. Запустите клиент снова, чтобы восстановить управление.';
      el.reconnectBanner.hidden = true;
    } finally {
      refreshing = false;
    }
  }

  el.copyIp.addEventListener('click', () => {
    if (last?.assignedIp) copyText(last.assignedIp, `IP-адрес ${last.assignedIp} скопирован`);
  });

  el.copyInvite.addEventListener('click', async () => {
    try {
      const data = await api('/api/invite');
      await copyText(data.invite, 'Секретный инвайт скопирован. Передавайте его только доверенным устройствам.');
    } catch (err) {
      showToast(`Не удалось получить инвайт: ${err.message}`, true);
    }
  });

  el.disconnect.addEventListener('click', async () => {
    el.disconnect.disabled = true;
    try {
      await api('/api/disconnect', { method: 'POST', body: '{}' });
      showToast('Отключаем VPN…');
      applyStopped();
    } catch (err) {
      el.disconnect.disabled = false;
      showToast(`Не удалось отключиться: ${err.message}`, true);
    }
  });

  document.querySelectorAll('.nav-item').forEach((item) => {
    item.addEventListener('click', () => {
      const target = item.dataset.target;
      setActiveNav(target);
      const section = document.getElementById(target);
      if (section) {
        const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        section.scrollIntoView({ behavior: reduced ? 'auto' : 'smooth', block: 'start' });
      }
    });
  });

  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) refresh();
  });

  refresh();
  window.setInterval(refresh, 1000);
})();
