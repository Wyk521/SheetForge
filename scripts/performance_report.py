#!/usr/bin/env python3
"""Create compact Markdown/CSV from the completed batch records."""
import argparse
import csv
import json
from pathlib import Path
import statistics


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('matrix', type=Path)
    args = parser.parse_args()
    report = json.loads((args.matrix/'matrix.json').read_text())
    assert report.get('complete'), 'Finish the matrix before summarizing it.'
    def selected(case, stage, label):
        return [r for r in report['runs'] if (r['case'],r['stage'],r['label'])==(case,stage,label)]
    def median(values,key): return statistics.median(r[key] for r in values)
    rows=[]
    for case in report['metadata']['cases']:
        for stage in sorted({r['stage'] for r in report['runs'] if r['case']==case['name']}):
            a=selected(case['name'],stage,'baseline'); b=selected(case['name'],stage,'current')
            if len(a)!=3 or len(b)!=3: continue
            rows.append(dict(case=case['name'],stage=stage,before_ms=median(a,'ms'),after_ms=median(b,'ms'),
                time_change=median(b,'ms')/median(a,'ms')-1,before_rss_mib=median(a,'rss_bytes')/1024**2,
                after_rss_mib=median(b,'rss_bytes')/1024**2,rss_change=median(b,'rss_bytes')/median(a,'rss_bytes')-1))
    with (args.matrix/'summary.csv').open('w') as stream:
        writer=csv.DictWriter(stream,fieldnames=list(rows[0]),lineterminator="\n");writer.writeheader();writer.writerows(rows)
    lines=['# SheetForge 批量性能验证','',
        f"基线 `{report['metadata']['baseline']}`；共 {len(report['metadata']['cases'])} 组输入、{len(report['runs'])} 次阶段执行。源文件哈希、构建条件和原始数据见 matrix.json。",'',
        '同机 Release、同批文件；普通对照各三次取中位数。预览计时在扫描完成后开始，进程峰值内存包含准备阶段；行流计时包含内容哈希。系统文件缓存未清空。千万行仅做一次压力与内容验证，不作速度结论。','','| 场景 | 环节 | 旧版 ms | 新版 ms | 时间变化 | 旧/新 RSS MiB |','|---|---|---:|---:|---:|---:|']
    highlights={('xlsx_inline_1m_16','source_preview_warm'),('xlsx_shared_100k_64','source_preview_warm'),
        ('xlsx_inline_10k_512','source_preview_warm'),('csv_100files_1k_64','check_xlsx'),
        ('csv_100files_1k_64','check_pg'),('csv_1m_16','stream_filter_late'),('csv_1m_16','stream_dedup'),
        ('csv_gbk_100k_64','stream_dedup')}
    for row in rows:
        if len(report['metadata']['cases']) == 1 or (row['case'],row['stage']) in highlights:
            lines.append(f"| {row['case']} | {row['stage']} | {row['before_ms']:.2f} | {row['after_ms']:.2f} | {row['time_change']:+.1%} | {row['before_rss_mib']:.1f} / {row['after_rss_mib']:.1f} |")
    lines += ['','## 压缩实验（未上线）：时间与体积','', '| 场景 | 普通 ms | 快速 ms | 时间变化 | 普通/快速 MiB |','|---|---:|---:|---:|---:|']
    comparisons=[]
    for case in report['metadata']['cases']:
        normal=selected(case['name'],'merge_xlsx','current');fast=selected(case['name'],'merge_xlsx_fast','current')
        if len(normal)==len(fast)==3:
            size=lambda records: statistics.median(r['data']['output_bytes'] for r in records)/1024**2
            comparisons.append((median(fast,'ms')/median(normal,'ms')-1, size(fast)/size(normal)-1))
            lines.append(f"| {case['name']} | {median(normal,'ms'):.2f} | {median(fast,'ms'):.2f} | {median(fast,'ms')/median(normal,'ms')-1:+.1%} | {size(normal):.2f} / {size(fast):.2f} |")
    if comparisons and report['metadata'].get('writer') == 'rust_xlsxwriter':
        def span(values):
            low, high = f'{min(values):+.1%}', f'{max(values):+.1%}'
            return low if low == high else f'{low} 至 {high}'
        times, sizes = zip(*comparisons)
        lines += ['', f'本次 Rust 写入器的 {len(times)} 组对照中，耗时变化 {span(times)}，文件体积变化 {span(sizes)}。']
    else:
        lines += ['', '本轮没有足够的同后端三次压缩对照数据。']
    lines += ['',
        '## 内容核验','', '| 输入 | 行数 | Sheet 数 | 新旧内容 |','|---|---:|---:|---|']
    for case in report['metadata']['cases']:
        name=case['name'];a=selected(name,'verify_output','baseline');b=selected(name,'verify_output','current')
        assert a and b and a[0]['data']['hash']==b[0]['data']['hash']
        merged=selected(name,'merge_xlsx','current')[0]['data']
        lines.append(f"| {name} | {merged['rows']:,} | {merged['sheets']} | 一致 |")
    lines += ['', '测量环境见 matrix.json。本报告只覆盖本次合成数据与引擎测试。','']
    (args.matrix/'report.md').write_text('\n'.join(lines))
    print(args.matrix/'report.md')


if __name__=='__main__': main()
