// From project root: npm install --prefix target/icon-tools --no-save @resvg/resvg-js@2.6.2
// Then run node assets/export.cjs on Windows with Segoe UI installed.
const { Resvg } = require('../target/icon-tools/node_modules/@resvg/resvg-js')
const fs = require('node:fs')
const mark = fs.readFileSync('assets/signalmast-term.svg', 'utf8').trim()
const render = (svg, width) => new Resvg(svg, {fitTo:{mode:'width',value:width}}).render().asPng()
const sizes = [16,20,24,32,40,48,64,96,128,256]
const header = Buffer.alloc(6 + sizes.length * 16)
header.writeUInt16LE(1,2)
header.writeUInt16LE(sizes.length,4)
let offset = header.length
const images = sizes.map((size,index) => {
  const png = render(mark,size)
  const pos = 6 + index * 16
  header[pos] = header[pos+1] = size % 256
  header.writeUInt16LE(1,pos+4)
  header.writeUInt16LE(32,pos+6)
  header.writeUInt32LE(png.length,pos+8)
  header.writeUInt32LE(offset,pos+12)
  offset += png.length
  return png
})
fs.writeFileSync('assets/signalmast-term.ico',Buffer.concat([header,...images]))
fs.writeFileSync('assets/signalmast-term.png',render(mark,512))
for (const dark of [false,true]) {
  const name = 'assets/signalmast-term-logo' + (dark?'-dark':'')
  const logo = mark.replace('width="512" height="512" viewBox="0 0 256 256"','width="960" height="256" viewBox="0 0 960 256"').replace('</svg>',
    '<g font-family="Segoe UI, sans-serif" font-weight="700" letter-spacing="-3"><text x="292" y="122" font-size="118" fill="'+(dark?'#f4fbff':'#102744')+'">Signalmast</text>'+
    '<text x="296" y="216" font-size="84" fill="'+(dark?'#50f8d1':'#00847f')+'">Terminals</text></g>\n</svg>')
  fs.writeFileSync(name+'.svg',logo+'\n')
  fs.writeFileSync(name+'.png',render(logo,960))
}

