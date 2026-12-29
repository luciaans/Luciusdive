const { contextBridge, ipcRenderer } = require('electron')
contextBridge.exposeInMainWorld('lucius', {
  send: bytes => ipcRenderer.invoke('voice', bytes),
  stop: () => ipcRenderer.send('stop'),
  close: () => ipcRenderer.send('close-widget'),
  listen: callback => {
    const handle = (_, data) => callback(data)
    ipcRenderer.on('progress', handle)
    ipcRenderer.send('widget-ready')
    return () => ipcRenderer.off('progress', handle)
  }
})
