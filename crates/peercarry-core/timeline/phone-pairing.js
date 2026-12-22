/* ------------------------------------------------------------ phone pairing */
let mobileTicket = null;
let mobileGeneration = 0;
let mobileBusy = 0;
navLabel('tab-mobile', zh ? '连接手机' : 'Connect phone', 'phone');
$('tab-mobile').onclick = () => showTab('mobile');
$('mobile-title').textContent = zh ? '手机与电脑，扫码连接' : 'Pair your phone with this computer';
$('mobile-help').textContent = zh
  ? '手机无需安装 Tailscale。生成配对码，在 PeerCarry 手机端选择“设备 → 扫码连接电脑”，确认后即可查看共享历史、发送文字和文件。内容不会自动写入剪贴板。'
  : 'No Tailscale app needed on your phone. Generate a code, then open Devices → Scan on PeerCarry mobile. Pairing grants history access and text/file uploads. Clipboard writes remain manual.';
$('mobile-relay-title').textContent = zh ? '跨网连接：配置自己的中继（可选）' : 'Across networks: your relay (optional)';
$('mobile-relay-help').textContent = zh
  ? '填写已部署的 FRP TCP 转发地址，映射到本机 127.0.0.1:5197。TLS 在本机终止；中继只转发密文。修改中继前请先停止连接。'
  : 'Enter an existing FRP TCP relay mapped to 127.0.0.1:5197. TLS terminates on this computer. Stop connections before changing the relay.';
$('mobile-pair').textContent = zh ? '生成配对二维码' : 'Generate pairing code';
$('mobile-stop').textContent = zh ? '停止手机连接' : 'Stop phone connections';
$('mobile-copy').textContent = zh ? '复制配对内容' : 'Copy pairing payload';
$('mobile-devices-title').textContent = zh ? '已配对设备' : 'Paired devices';
$('mobile-session-note').textContent = zh
  ? '配对码 5 分钟内有效，只可配对一台手机。会话最长 24 小时，任一端重启后需重新扫码。切换电脑网络后先停止连接，再重新生成。关闭此页面不会断开已配对设备。'
  : 'Codes expire in 5 minutes and pair one phone. Sessions last up to 24 hours; restarting either app requires another scan. Stop and regenerate after changing the computer network. Closing this page keeps paired devices connected.';
function clearMobileQr() {
  mobileTicket = null;
  $('mobile-qr-area').hidden = true;
  $('mobile-qr').removeAttribute('src');
  window.PeerCarryLocale?.retry?.();
}
async function mobileApi(path, method = 'GET', body) {
  let res;
  try {
    res = await fetch('/v1/mobile/' + path, {method, cache:'no-store',
      headers: {'content-type':'application/json'}, body: body === undefined ? undefined : JSON.stringify(body)});
  } catch (_) {
    throw new Error(zh ? '连接失败，请稍后重试。' : 'Could not connect. Try again shortly.');
  }
  if (!res.ok) {
    let code = ''; try { code = (await res.json()).error || ''; } catch (_) {}
    const errors = {
      NO_LAN_ADDRESS: zh ? '未找到局域网 IPv4，请连接 Wi-Fi/网线，或配置跨网中继。' : 'No LAN IPv4 found. Connect to Wi-Fi/Ethernet or configure a relay.',
      INVALID_RELAY_URL: zh ? '中继地址需为 https://主机:端口，不含路径或账号。' : 'Use an HTTPS origin without paths or credentials.',
      STOP_BEFORE_CHANGING_RELAY: zh ? '请先停止手机连接，再修改中继。' : 'Stop phone connections before changing the relay.',
      MOBILE_LISTENER_UNAVAILABLE: zh ? '无法启动手机端口 5197，请检查端口占用和上传配置。' : 'Cannot start port 5197. Check port availability and upload configuration.'
    };
    throw new Error(errors[code] || (zh ? '请求失败：HTTP ' : 'Request failed: HTTP ') + res.status);
  }
  return res.status === 204 ? null : res.json();
}
async function loadMobileStatus() {
  const generation = mobileGeneration;
  try {
    const data = await mobileApi('status');
    if (generation !== mobileGeneration) return;
    $('mobile-stop').disabled = !data.running;
    if (data.running) $('mobile-relay').value = data.relay || '';
    if (mobileTicket && ['used','expired','none'].includes(data.pairing)) {
      clearMobileQr();
      $('mobile-status').textContent = data.pairing === 'used'
        ? (zh ? '手机已配对。可在下方撤销授权。' : 'Phone paired. You can revoke access below.')
        : (zh ? '配对码已失效，请重新生成。' : 'Code expired. Generate a new one.');
    }
    const list = $('mobile-devices'); list.replaceChildren();
    for (const device of data.devices) {
      const row = document.createElement('p');
      const name = document.createElement('span'); name.textContent = device.name + ' · ' + device.id.slice(0,8) + ' ';
      const button = document.createElement('button'); button.className = 'secondary';
      button.textContent = zh ? '撤销连接' : 'Revoke';
      button.onclick = async () => {
        mobileBusy++;
        button.disabled = true;
        try { await mobileApi('devices/' + encodeURIComponent(device.id), 'DELETE'); await loadMobileStatus(); }
        catch (e) { $('mobile-status').textContent = e.message; button.disabled = false; }
        finally { mobileBusy--; window.PeerCarryLocale?.retry?.(); }
      };
      row.append(name, button); list.append(row);
    }
    if (!data.devices.length) list.textContent = zh ? '暂无已配对手机' : 'No paired phones';
  } catch (e) { $('mobile-status').textContent = e.message; }
}
$('mobile-pair').onclick = async () => {
  mobileBusy++;
  mobileGeneration++;
  $('mobile-pair').disabled = true; clearMobileQr();
  try {
    const result = await mobileApi('pairing', 'POST', {relay: $('mobile-relay').value.trim() || null});
    mobileTicket = result.ticket;
    $('mobile-qr').src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(result.qr_svg);
    $('mobile-qr-area').hidden = false;
    $('mobile-status').textContent = zh ? '等待手机扫码确认。请勿分享配对码。' : 'Waiting for phone confirmation. Keep this code private.';
    updateMobileExpiry(); await loadMobileStatus();
  } catch (e) { $('mobile-status').textContent = e.message; }
  finally { $('mobile-pair').disabled = false; mobileBusy--; window.PeerCarryLocale?.retry?.(); }
};
$('mobile-copy').onclick = async () => {
  if (!mobileTicket) return;
  mobileBusy++;
  try { await navigator.clipboard.writeText(JSON.stringify(mobileTicket));
    $('mobile-status').textContent = zh ? '已复制，请粘贴到手机“手动输入配对码”。' : 'Copied. Paste into Enter pairing code on your phone.';
  } catch (_) { $('mobile-status').textContent = zh ? '复制失败，请使用二维码。' : 'Copy failed. Please scan the QR code.'; }
  finally { mobileBusy--; window.PeerCarryLocale?.retry?.(); }
};
$('mobile-stop').onclick = async () => {
  mobileBusy++;
  mobileGeneration++;
  try { await mobileApi('stop', 'POST', {}); clearMobileQr();
    $('mobile-status').textContent = zh ? '所有手机连接已停止，授权已撤销。' : 'Phone connections stopped and authorizations revoked.';
    await loadMobileStatus();
  } catch (e) { $('mobile-status').textContent = e.message; }
  finally { mobileBusy--; window.PeerCarryLocale?.retry?.(); }
};
function updateMobileExpiry() {
  if (!mobileTicket) return;
  const seconds = mobileTicket.expires_at - Math.floor(Date.now()/1000);
  if (seconds <= 0) {
    clearMobileQr(); $('mobile-status').textContent = zh ? '配对码已过期，请重新生成。' : 'Pairing code expired.'; return;
  }
  $('mobile-expiry').textContent = (zh ? '剩余有效时间：' : 'Expires in ') + Math.floor(seconds/60) + ':' + String(seconds%60).padStart(2,'0');
}
setInterval(() => { updateMobileExpiry(); if (!$('mobile-connect').hidden && !document.hidden) loadMobileStatus(); }, 3000);

