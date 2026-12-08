void import('./main').catch(() => {
  const opening = document.querySelector('.workbench-boot')
  const panel = opening?.querySelector('.workbench-boot-panel')
  const message = opening?.querySelector('.workbench-boot-message')
  if (!panel || !message || !opening) return
  opening.setAttribute('role', 'alert')
  opening.removeAttribute('aria-label')
  opening.querySelector('.workbench-boot-track')?.remove()
  opening.querySelector('.workbench-boot-fold')?.classList.add('boot-stopped')
  message.textContent = '工作台加载失败'
  const retry = document.createElement('button')
  retry.type = 'button'
  retry.className = 'workbench-boot-retry'
  retry.textContent = '重新加载'
  retry.onclick = () => location.reload()
  panel.append(retry)
})
