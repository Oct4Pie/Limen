/* Public aggregate refresh. No cookies, identities, trackers or remote scripts. */
const api='https://limen-telemetry.jilrot.workers.dev';
const root=document.querySelector('[data-compat]');
if(root){
 const game=root.dataset.game,preview=root.dataset.preview==='true';
 const text=(tag,value,parent)=>{const n=document.createElement(tag);n.textContent=String(value??'Unavailable');parent.append(n);return n;};
 function metric(value,parent){
  if(value==null||(typeof value==='object'&&Object.keys(value).length===0)){text('p','Not enough reports',parent);return;}
  if(Array.isArray(value)){const list=document.createElement('ul');for(const item of value){const li=document.createElement('li');metric(item,li);list.append(li);}parent.append(list);return;}
  if(typeof value==='object'){const table=document.createElement('table'),body=document.createElement('tbody');for(const [key,item] of Object.entries(value)){const row=document.createElement('tr'),heading=text('th',key.replaceAll('_',' '),row);heading.scope='row';const cell=document.createElement('td');metric(item,cell);row.append(cell);body.append(row);}table.append(body);parent.append(table);return;}
  text('span',value,parent);
 }
 function display(games){
  if(game){const g=games.find(g=>String(g.steam_app_id)===game);if(!g||typeof g.sessions!=='number')return;root.querySelector('[data-live]').textContent=g.status+' · '+g.sessions+' sessions · '+Math.round(g.worked*100)+'% worked';for(const section of root.querySelectorAll('[data-metric]')){section.replaceChildren();metric(g[section.dataset.metric],section);}return;}
  const query=root.querySelector('[name=search]'),status=root.querySelector('[name=status]'),chip=root.querySelector('[name=chip]');
  const filter=()=>{for(const row of root.querySelectorAll('[data-game-row]'))row.hidden=!row.dataset.name.includes(query.value.toLowerCase())||(status.value&&row.dataset.status!==status.value)||(chip.value&&!row.dataset.chips.split('|').includes(chip.value));};
  for(const input of [query,status,chip])input.addEventListener('input',filter);
  for(const g of games){const row=root.querySelector('[data-game-row="'+g.steam_app_id+'"]');if(row){row.dataset.status=g.status;row.querySelector('[data-live]').textContent=g.status+' · '+g.sessions+' sessions · '+Math.round(g.worked*100)+'% worked';}}
  filter();
 }
 display([]);
 if(!preview)fetch(api+'/v1/compat'+(game?'/'+game:''),{credentials:'omit',redirect:'error'}).then(r=>r.ok?r.json():Promise.reject()).then(d=>display(game?[d]:d.games)).catch(()=>{});
 const form=root.querySelector('form[data-request]');
 if(form)form.addEventListener('submit',async e=>{e.preventDefault();const message=form.querySelector('[role=status]');if(preview){message.textContent='Requests are disabled in this local preview.';return;}const id=Number(new FormData(form).get('steam_app_id'));if(!Number.isSafeInteger(id)||id<=0||id>4294967295){message.textContent='Enter a Steam app ID.';return;}try{const r=await fetch(api+'/v1/requests',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({steam_app_id:id}),credentials:'omit',redirect:'error'});if(!r.ok)throw Error();const d=await r.json();message.textContent=d.counted?'Request counted.':'You already requested this game today.';}catch{message.textContent='Couldn’t send the request. Try again later.';}});
}
